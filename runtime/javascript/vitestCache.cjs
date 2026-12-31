"use strict";
// What a Vitest worker keeps from one test file to the next: the code V8
// compiled, and the files Vitest's server has already returned.
const Module = require("node:module");
const { resolve } = require("node:path");
const vm = require("node:vm");
const { FILE_MODE, files, makeDirectory, own, ownCrypto, part } = require("./processStart.cjs");
const { existsSync, readFileSync, renameSync, writeFileSync } = files;

// Compiled code for instrumented modules, kept for the rest of the run.
//
// Vitest evaluates every module a test file imports in a fresh worker for
// each test file, and compiles each again: an instrumented module is several
// times its source, so most of what Supercov added to a large unit suite was
// V8 compiling the same instrumented text over and over. V8 can start from
// code it compiled before (a script's cached data), checks it against the
// source and its own version and flags, and compiles afresh when it does not
// match, so a module behaves as it would have either way.
//
// `vm.runInThisContext` is what Vitest's module runner calls; it is wrapped
// for instrumented text alone. Each compiled module's code is written once
// its test file is done, when it holds the functions the file ran as well as
// the module's top level, for the workers after it to start from.

// The installed wrapper carries its state: where the cache is, and the
// scripts compiled with no cached data that matched, each with where to keep
// its code. Any copy of this module saves what the one wrapper compiled.
const STATE = Symbol.for("supercov.compileCache");
const MARK = "__supercov";

/**
 * Wraps `vm.runInThisContext` in this process to compile instrumented text
 * from what `directory` keeps. Once per process: every copy of the runtime
 * shares the one wrapper.
 */
function installCompileCache(directory, strong = false) {
    if (!directory || vm.runInThisContext[STATE])
        return;
    const original = vm.runInThisContext;
    const { createHash } = ownCrypto();
    const state = { directory, unsaved: [] };
    const cached = function runInThisContext(code, options) {
        // A strong pass runs the test module itself once per mutant. Keep
        // Vitest's Vite wrappers too, leaving ordinary vm calls alone.
        if (typeof code !== "string" || (options !== undefined && (options === null || typeof options !== "object")) ||
            !(code.includes(MARK) || (strong && code.startsWith("'use strict';async (__vite_ssr_exports__,"))))
            return Reflect.apply(original, this, arguments);
        // A byte per code unit suffices for most modules. Keep both bytes
        // otherwise, even for an unpaired surrogate. The separator tells
        // the two encodings apart when their bytes would be identical.
        const wide = /[^\x00-\xff]/.test(code);
        const key = createHash("sha256")
            .update(code, wide ? "utf16le" : "latin1")
            .update(wide ? "\0" : "\x01")
            .update(JSON.stringify([options?.filename, options?.lineOffset, options?.columnOffset]))
            .digest("hex");
        const file = resolve(directory, key);
        let cachedData;
        try {
            cachedData = readFileSync(file);
        }
        catch {
            cachedData = undefined;
        }
        // What `vm.runInThisContext` does, with the cached data.
        const script = new vm.Script(code, { ...options, cachedData });
        if (cachedData === undefined || script.cachedDataRejected)
            state.unsaved.push([file, script]);
        return script.runInThisContext(options);
    };
    cached[STATE] = state;
    vm.runInThisContext = cached;
    // Vitest ends a worker by a signal once its tests are over. Node writes
    // the code it compiled of the packages the worker loaded where a process
    // ends itself by a signal, not where one ends it at once: every worker
    // compiled all of them again.
    if (Module.getCompileCacheDir?.())
        part("./runtime.mjs").holdSignals();
}

/**
 * Writes the code of each module compiled since the last save without cached
 * data: what V8 holds of it now, the functions run so far included. A file
 * another worker wrote meanwhile is replaced whole, never torn. Supercov's own
 * is written with them.
 */
function saveCompileCache() {
    own?.keep?.();
    const state = vm.runInThisContext[STATE];
    if (!state || state.unsaved.length === 0)
        return;
    const scripts = state.unsaved.splice(0);
    try {
        makeDirectory(state.directory);
        for (const [file, script] of scripts) {
            const partial = `${file}.${process.pid}.${Math.random().toString(36).slice(2)}`;
            writeFileSync(partial, script.createCachedData(), { mode: FILE_MODE });
            renameSync(partial, file);
        }
    }
    catch {
        // A cache that cannot be written is compiled again next time.
    }
}

// During collection only, answer repeated module requests with the exact
// temporary file that this project's Vitest server has already returned.
function useViteFiles(state) {
    const table = state?.providedContext?.__supercov_vite_files__;
    if (typeof table !== "string" || !state.rpc || state.ctx?.pool !== "forks" || state.ctx.invalidates?.length)
        return;
    let files;
    try {
        const catalogue = JSON.parse(readFileSync(table, "utf8"));
        if (catalogue.pid !== process.ppid)
            return;
        files = new Map(catalogue.files);
    }
    catch {
        return;
    }
    const rpc = state.rpc;
    function fetch(id, mode) {
        const file = files.get(mode + ":" + id);
        if (!file || !existsSync(table) || !existsSync(file))
            return rpc.fetch(id, mode);
        return Promise.resolve({ id: file });
    }
    const collecting = new Proxy(rpc, {
        get(target, name, receiver) {
            // Hooks and tests may observe the event loop turn of a dynamic
            // import. Restore the original RPC before running either.
            if (name === "onCollected")
                restore();
            return name === "fetch" ? fetch : Reflect.get(target, name, receiver);
        },
    });
    function restore() {
        files.clear();
        if (state.rpc === collecting)
            state.rpc = rpc;
    }
    state.rpc = collecting;
    return restore;
}

module.exports = { installCompileCache, saveCompileCache, useViteFiles };
