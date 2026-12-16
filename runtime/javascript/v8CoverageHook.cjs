"use strict";
// A child that writes V8's coverage has its files read through the
// instrumented copies when it exits (v8Coverage.cjs), before its parent reads
// them: c8 when its child exits, Node's test runner after its last test. A
// preload of its own (`--require`): Node's test runner loads no `--import`
// preload in its own process. The reader loads where a child wrote V8's coverage.
const childProcess = require("node:child_process");
const { resolve } = require("node:path");
// Node runs --require before linking --import. Enable the run's compile
// cache here so each test process can reuse the preload itself as well as
// the packages it imports. Node validates the code against the source.
function enableNodeCompileCache(directory) {
    // Keep a command's own cache. On Windows node --test can hang with
    // this cache, and worker threads can stall AVA on cache writes at exit.
    if (!directory || process.platform === "win32" || process.env.NODE_COMPILE_CACHE !== undefined ||
        !require("node:worker_threads").isMainThread)
        return;
    // V8 can omit function detail for deserialized bytecode. A command
    // collecting native coverage must compile its own functions afresh.
    if (process.env.NODE_V8_COVERAGE || process.execArgv.includes("--experimental-test-coverage") ||
        process.env.NODE_OPTIONS?.split(/\s+/).includes("--experimental-test-coverage"))
        return;
    const Module = require("node:module");
    if (typeof Module.enableCompileCache !== "function")
        return;
    // npm and npx load hundreds of modules once and run no project code.
    // Their children load this hook independently.
    try {
        if (/[\\/]npm[\\/]bin[\\/]np[mx]-cli\.js$/.test(require("node:fs").realpathSync(process.argv[1] ?? "")))
            return;
    }
    catch {
        // An eval or stdin script may have no entry file.
    }
    // A container can use a different user and module paths. Its code
    // stays in this run's scratch space, separate from the host cache.
    Module.enableCompileCache(resolve(directory, process.env.SUPERCOV_CONTAINER === "1" ? "container-node" : "node"));
}
enableNodeCompileCache(process.env.SUPERCOV_COMPILE_CACHE);

// NODE_TEST_CONTEXT alone is inherited by commands a test launches.
// Only the isolated child Node launched for this file owns its background work.
if (process.env.SUPERCOV_NODE_TEST_PARENT) {
    if (process.env.SUPERCOV_NODE_TEST_PARENT === String(process.ppid))
        process[Symbol.for("supercov.nodeTestEntry")] = process.argv[1];
    delete process.env.SUPERCOV_NODE_TEST_PARENT;
}
const PATCHED = Symbol.for("supercov.v8CoverageSpawn");
// Every child starts through `ChildProcess.prototype.spawn`, Node's test
// runner's too, whose `spawn` was taken before `child_process` was patched
// here: this listener is the first.
if (!globalThis[PATCHED]) {
    globalThis[PATCHED] = true;
    const prototype = childProcess.ChildProcess.prototype;
    const original = prototype.spawn;
    const isolated = process.execArgv.includes("--test") && !process.env.NODE_TEST_CONTEXT;
    const runner = process.versions.node.startsWith("22.") && process.execArgv.includes("--test");
    prototype.spawn = function supercovSpawn(options) {
        if (runner && /\.m?ts$/.test(options?.args?.at(-1)) &&
            options.envPairs?.some(pair => pair.startsWith("NODE_TEST_CONTEXT=")))
            require("./nodeTypes.cjs").forWorker(options);
        if (isolated && options?.envPairs?.includes("NODE_TEST_CONTEXT=child-v8"))
            options.envPairs.push(`SUPERCOV_NODE_TEST_PARENT=${process.pid}`);
        const launched = Reflect.apply(original, this, arguments);
        const pair = Array.isArray(options?.envPairs)
            ? options.envPairs.findLast((entry) => typeof entry === "string" && entry.startsWith("NODE_V8_COVERAGE="))?.slice("NODE_V8_COVERAGE=".length)
            : process.env.NODE_V8_COVERAGE;
        if (pair) {
            const directory = resolve(typeof options?.cwd === "string" ? options.cwd : process.cwd(), pair);
            // Node's own test coverage sets NODE_V8_COVERAGE to a directory
            // of its own and reads it itself.
            const forNode = [...process.execArgv, ...(process.env.NODE_OPTIONS ?? "").split(/\s+/)].includes("--experimental-test-coverage") &&
                directory === resolve(process.env.NODE_V8_COVERAGE ?? "");
            this.once("exit", () => require("./v8Coverage.cjs").rewriteV8Coverage(directory, forNode));
        }
        return launched;
    };
}
