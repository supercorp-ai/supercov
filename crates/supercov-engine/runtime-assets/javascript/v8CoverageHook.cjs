"use strict";
// A child that writes V8's coverage has its files read through the
// instrumented copies when it exits (v8Coverage.cjs), before its parent reads
// them: c8 when its child exits, Node's test runner after its last test. A
// preload of its own (`--require`): Node's test runner loads no `--import`
// preload in its own process. Every process loads it, so it holds only the
// patch; the reader loads where a child wrote V8's coverage.
const childProcess = require("node:child_process");
const { resolve } = require("node:path");
const PATCHED = Symbol.for("supercov.v8CoverageSpawn");
// Every child starts through `ChildProcess.prototype.spawn`, Node's test
// runner's too, whose `spawn` was taken before `child_process` was patched
// here: this listener is the first.
if (!globalThis[PATCHED]) {
    globalThis[PATCHED] = true;
    const prototype = childProcess.ChildProcess.prototype;
    const original = prototype.spawn;
    prototype.spawn = function supercovSpawn(options) {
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
