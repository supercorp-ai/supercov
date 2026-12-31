"use strict";
// What Node loads first in every process of a measured command (`--require`),
// and what loads the rest of Supercov there (processStart.cjs).
//
// V8 compiles a function when it is first called, so in a suite of hundreds
// of short processes it compiled the same few hundred functions of Supercov's
// in each. It can give what it has compiled of a script, the functions that
// ran among them, for another process to start from. Node's compile cache
// keeps a file's code as it is before the file runs, without them. So the
// files that processes load are one script too, own.cjs, and its code is kept
// beside Node's cache for the rest of the run and for the runs after it.
//
// This file and the functions every process starts with are read by all of
// them, so they do little that a short process would notice: V8 makes each
// regular expression anew in each process, which takes longer than the rest of
// most functions here. And the functions of this file are in parentheses: V8
// compiles those along with the file, and so Node's cache has them.
const { getBuiltinModule = require } = process;
const { closeSync, fsyncSync, openSync, readFileSync, realpathSync, renameSync, writeFileSync } = getBuiltinModule("node:fs");
const Module = getBuiltinModule("node:module");
const { resolve, sep } = getBuiltinModule("node:path");
const { Script } = getBuiltinModule("node:vm");
const { createCachedData, runInThisContext } = Script.prototype;
// A worker thread cannot change its directory, and Node marks the function
// there. `node:worker_threads` would say too, at the cost of loading it.
const inWorkerThread = () => process.chdir.disabled === true;
// Node runs --require before linking --import. Enable the run's compile
// cache here so each test process can reuse the preload itself as well as
// the packages it imports. Node validates the code against the source.
const enableNodeCompileCache = (function (directory) {
    // Keep a command's own cache. On Windows node --test can hang with
    // this cache, and worker threads can stall AVA on cache writes at exit.
    if (!directory || process.platform === "win32" || process.env.NODE_COMPILE_CACHE !== undefined)
        return;
    // V8 can omit function detail for deserialized bytecode. A command
    // collecting native coverage must compile its own functions afresh.
    if (process.env.NODE_V8_COVERAGE || process.execArgv.includes("--experimental-test-coverage") ||
        process.env.NODE_OPTIONS?.split(" ").includes("--experimental-test-coverage"))
        return;
    if (typeof Module.enableCompileCache !== "function")
        return;
    // A Vitest worker can read the single script of our own code from
    // this run without enabling Node's package cache for the thread.
    if (inWorkerThread())
        return process.env.SUPERCOV_INSIDE_VITEST === "1" &&
            process.env.SUPERCOV_STRONG !== "1" ? directory : undefined;
    // A container can use a different user and module paths. Its code
    // stays in this run's scratch space, separate from the host cache.
    Module.enableCompileCache(resolve(directory, process.env.SUPERCOV_CONTAINER === "1" ? "container-node" : "node"));
    // Node keeps the code of each version, with each set of V8's flags, apart.
    return Module.getCompileCacheDir();
});
// npm and npx load hundreds of modules, none of them a project's, and keep
// the code of those themselves. Their children load this hook independently.
const isNpm = (function () {
    const file = process.argv[1] ?? "";
    if (!["npm", "npx", "npm-cli.js", "npx-cli.js"].includes(file.slice(Math.max(file.lastIndexOf("/"), file.lastIndexOf("\\")) + 1)))
        return false;
    try {
        return /[\\/]npm[\\/]bin[\\/]np[mx]-cli\.js$/.test(realpathSync(file));
    }
    catch {
        // A name that is no file's.
        return false;
    }
});
// Processes of one kind run much the same of Supercov: a runner's worker, a
// program some test started, that of a test file under `node --test`, and any
// other. A worker may have the settings of a program too.
const kindOfProcess = (function () {
    if (process.argv[1]?.includes("node_modules") && /[\\/]node_modules[\\/].*[\\/](?:entry|workers?)[\\/]/.test(process.argv[1]))
        return "worker";
    if (process.env.SUPERCOV_CONTEXT !== undefined)
        return "program";
    return process.env.NODE_TEST_CONTEXT !== undefined ? "test" : "main";
});
// How many processes of a kind add what they ran that those before did not.
const GENERATIONS = 3;
// A kept file begins with whose code it is and how many processes added to
// it. V8 reads the code where it is only from an address it can align to.
const HEAD = 72;
/**
 * Supercov's files as functions of one script, by name: what Node makes of a
 * CommonJS file. Undefined where there is no such script or no place to keep
 * its code; each file is then compiled as it loads.
 */
const ownFiles = (function (directory, ofRun) {
    const file = `${__dirname}${sep}own.cjs`;
    let text;
    try {
        // As ASCII, which it is: Node reads UTF-8 into one buffer after another.
        text = readFileSync(file).latin1Slice();
    }
    catch {
        return undefined;
    }
    // V8 tells one text from another by its length alone, so the first line
    // has a digest of the rest. With it is the run's collector, which is no
    // part of the code.
    const [identity, instance] = text.slice(2, text.indexOf("*/")).split(" ");
    const kind = inWorkerThread() ? "vitest-thread" : kindOfProcess();
    const kept = `${directory}${sep}supercov-${kind}`;
    let generation = 0;
    let cachedData;
    try {
        const code = readFileSync(kept);
        if (code.latin1Slice(0, 64) === identity) {
            generation = code[64];
            cachedData = code.subarray(HEAD);
        }
    }
    catch {
        // None is kept yet.
    }
    const script = new Script(text, { filename: file, cachedData });
    if (script.cachedDataRejected)
        generation = 0;
    const files = Reflect.apply(runInThisContext, script, []);
    // What processes of the kind run is all there: there is nothing to keep.
    if (generation >= GENERATIONS)
        return { files, instance };
    const supercovWrites = () => {
        try {
            const next = generation + 1;
            // Of the processes that end with as much, one writes.
            closeSync(openSync(resolve(ofRun, `supercov-${kind}-${next}`), "wx"));
            const head = Buffer.alloc(HEAD);
            head.latin1Write(identity);
            head[64] = next;
            // V8 does not look whether the code is whole: what a power cut
            // left of it would crash each process after it.
            const partial = `${kept}.${process.pid}`;
            const descriptor = openSync(partial, "w", 0o600);
            writeFileSync(descriptor, Buffer.concat([head, Reflect.apply(createCachedData, script, [])]));
            fsyncSync(descriptor);
            closeSync(descriptor);
            renameSync(partial, kept);
        }
        catch {
            // Another process has, or this one may not write.
        }
    };
    return {
        files,
        instance,
        /** The code with what has run by now: of a worker that a signal will end, without an "exit". */
        keep: supercovWrites,
        /** Again after each file that has work of its own at exit: V8 gives what has run by then. */
        keepAtExit() {
            // Vitest saves the code when its work is done. Leave the thread
            // free to end without writing anything on the way out.
            if (inWorkerThread())
                return;
            process.removeListener("exit", supercovWrites);
            process.once("exit", supercovWrites);
        },
    };
});
const npm = isNpm();
const processStart = (function () {
    const ofRun = process.env.SUPERCOV_COMPILE_CACHE;
    const directory = npm ? undefined : enableNodeCompileCache(ofRun);
    const own = directory === undefined ? undefined : ownFiles(directory, ofRun);
    if (own === undefined)
        return require("./processStart.cjs");
    const file = `${__dirname}${sep}processStart.cjs`;
    const module = Module._cache[file] = new Module(file);
    module.filename = file;
    module.paths = [];
    module.own = own;
    Reflect.apply(own.files["./processStart.cjs"], module.exports, [module.exports, require, module, file, __dirname]);
    module.loaded = true;
    return module.exports;
});
const { part, start } = processStart();
start(npm);
part("./childProcesses.cjs");
