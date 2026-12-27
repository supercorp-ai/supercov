"use strict";
// What a process does to the ones it starts: a test runner tells the process
// of each test file that it is its own, and a child that writes V8's coverage
// has its files read through the instrumented copies when it exits
// (v8Coverage.cjs), before its parent reads them: c8 when its child exits,
// Node's test runner after its last test. Node's test runner loads no
// `--import` preload in its own process, so this comes with the other one.
const { resolve } = require("node:path");
const { builtin, onBuiltin, own } = require("./processStart.cjs");

// NODE_TEST_CONTEXT alone is inherited by commands a test launches.
// Only the isolated child Node launched for this file owns its background work.
if (process.env.SUPERCOV_NODE_TEST_PARENT) {
    if (process.env.SUPERCOV_NODE_TEST_PARENT === String(process.ppid))
        process[Symbol.for("supercov.nodeTestEntry")] = process.argv[1];
    delete process.env.SUPERCOV_NODE_TEST_PARENT;
}
// Node 24 and 25 copy NODE_OPTIONS onto test workers' command lines. The
// worker already inherits our preloads through its environment. A second
// copy in execArgv changes programs that inspect or forward Node's flags.
function keepWorkerArguments(options) {
    const inherited = options.envPairs.findLast(pair => pair.startsWith("NODE_OPTIONS="));
    // Match the trio written by own_node_options. The import is a URL,
    // the require a path quoted when it contains spaces.
    const own = /--enable-source-maps (--import=file:\S+\/\.supercov\/node_modules\/register\.mjs) --require=("(?:\\.|[^"\\])*v8CoverageHook\.cjs"|\S+v8CoverageHook\.cjs)/.exec(inherited);
    if (!own || !options.args.includes(own[1]))
        return;
    const path = own[2].startsWith('"') ? own[2].slice(1, -1).replace(/\\(.)/g, "$1") : own[2];
    const hook = "--require=" + path;
    if (!options.args.includes(hook))
        return;
    const user = inherited.slice("NODE_OPTIONS=".length, own.index) + inherited.slice(own.index + own[0].length);
    const maps = /(?:^|\s)"?--enable[-_]source[-_]maps\b/.test(user) ||
        process.execArgv.some(arg => /^--enable[-_]source[-_]maps\b/.test(arg));
    options.args = options.args.filter(arg => arg !== own[1] && arg !== hook && arg !== process[Symbol.for("supercov.wait")] && (maps || arg !== "--enable-source-maps"));
}
const PATCHED = Symbol.for("supercov.v8CoverageSpawn");
// Every child starts through `ChildProcess.prototype.spawn`, Node's test
// runner's too, whose `spawn` was taken before `child_process` was patched
// here: this listener is the first. The runner asks no one for the module, so
// its process has it patched now.
const testRunner = process.execArgv.includes("--test");
if (!globalThis[PATCHED]) {
    globalThis[PATCHED] = true;
    if (testRunner) {
        superviseSpawn(builtin("node:child_process"));
        own?.keepAtExit?.();
    }
    else
        onBuiltin("child_process", superviseSpawn);
}
function superviseSpawn(childProcess) {
    const prototype = childProcess.ChildProcess.prototype;
    const original = prototype.spawn;
    const isolated = testRunner && !process.env.NODE_TEST_CONTEXT;
    const runner = testRunner && process.versions.node.startsWith("22.");
    prototype.spawn = function supercovSpawn(options) {
        if (runner && /\.m?ts$/.test(options?.args?.at(-1)) &&
            options.envPairs?.some(pair => pair.startsWith("NODE_TEST_CONTEXT=")))
            require("./nodeTypes.cjs").forWorker(options);
        if (isolated && options?.envPairs?.includes("NODE_TEST_CONTEXT=child-v8")) {
            keepWorkerArguments(options);
            options.envPairs.push(`SUPERCOV_NODE_TEST_PARENT=${process.pid}`);
        }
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
