/*72cd68d2b18952c03f987f1d98924372cdb5793d335cf851977d881aab08859f __SUPERCOV_RUNTIME_INSTANCE__*/ ({
"./atomic.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { Buffer } = require("node:buffer");
const { dirname, resolve } = require("node:path");
const { appendJsonLineSync, fileMode, files, instanceToken, makeDirectory, openToAll, ownCrypto } = require("./processStart.cjs");
const { appendFileSync, closeSync, existsSync, fsyncSync, openSync, renameSync, rmSync, statSync, writeFileSync } = files;

const { random } = Math;
let named = 0;
/**
 * A name no other writer has: this process's randomness and time, and a count
 * of its own. A clone, which shares the first, is told apart as above.
 */
function uniqueName(clone = false) {
    return `${instanceToken(clone)}-${Math.floor(random() * 4294967296).toString(16)}-${(named++).toString(36)}`;
}

// SHA-256 of a text, as `createHash("sha256").update(text).digest("hex")`
// has it. Tests are named by it, in every process that runs one, and it is
// done long before Node's cryptography has loaded. It is WebAssembly, which
// scripts/sha256-wasm.mjs writes: as JavaScript, V8 optimized it in each of
// those processes, for longer than the names took to hash.
const SHA256 = "AGFzbQEAAAABBQFgAX8AAwIBAAUDAQABBxECBm1lbW9yeQIABGhhc2gAAArVBQHSBQENfyAAQcgAakEGdkEGdCEBIABBgAE6AMAFIABBwQVqQQAgASAAQX9sakF/avwLACABIABBHXZBGHhB/4H8B3EgAEEddkEIeEGA/oN4cXI2ArgFIAEgAEEDdEEYeEH/gfwHcSAAQQN0QQh4QYD+g3hxcjYCvAVBoAJBgAJBIPwKAABBACECA0BBACEDA0AgAyACIANqKALABUEYeEH/gfwHcSACIANqKALABUEIeEGA/oN4cXI2AsADIANBBGohAyADQcAASQ0ACwNAIAMoAoQDIQwgAygCuAMhDSADIAMoAoADIAMoAqQDaiAMQQd4IAxBEnhzIAxBA3ZzaiANQRF4IA1BE3hzIA1BCnZzajYCwAMgA0EEaiEDIANBgAJJDQALQQAoAqACIQRBACgCpAIhBUEAKAKoAiEGQQAoAqwCIQdBACgCsAIhCEEAKAK0AiEJQQAoArgCIQpBACgCvAIhC0EAIQMDQCALIAhBBnggCEELeHMgCEEZeHNqIAogCCAJIApzcXNqIAMoAgBqIAMoAsADaiEMIARBAnggBEENeHMgBEEWeHMgBCAFcSAGIAQgBXJxcmohDSAKIQsgCSEKIAghCSAHIAxqIQggBiEHIAUhBiAEIQUgDCANaiEEIANBBGohAyADQYACSQ0AC0EAQQAoAqACIARqNgKgAkEAQQAoAqQCIAVqNgKkAkEAQQAoAqgCIAZqNgKoAkEAQQAoAqwCIAdqNgKsAkEAQQAoArACIAhqNgKwAkEAQQAoArQCIAlqNgK0AkEAQQAoArgCIApqNgK4AkEAQQAoArwCIAtqNgK8AiACQcAAaiECIAIgAUkNAAtBACEDA0AgA0EDcy0AoAIhDCADQQF0IAxBBHZBMGogDEEEdkEJS0EnbGo6AMACIANBAXQgDEEPcUEwaiAMQQ9xQQlLQSdsajoAwQIgA0EBaiEDIANBIEkNAAsLC6cCAQBBAAugApgvikKRRDdxz/vAtaXbtelbwlY58RHxWaSCP5LVXhyrmKoH2AFbgxK+hTEkw30MVXRdvnL+sd6Apwbcm3Txm8HBaZvkhke+78adwQ/MoQwkbyzpLaqEdErcqbBc2oj5dlJRPphtxjGoyCcDsMd/Wb/zC+DGR5Gn1VFjygZnKSkUhQq3JzghGy78bSxNEw04U1RzCmW7Cmp2LsnCgYUscpKh6L+iS2YaqHCLS8KjUWzHGeiS0SQGmdaFNQ70cKBqEBbBpBkIbDceTHdIJ7W8sDSzDBw5SqrYTk/KnFvzby5o7oKPdG9jpXgUeMiECALHjPr/vpDrbFCk96P5vvJ4ccZn5glqha5nu3Lzbjw69U+lf1IOUYxoBZur2YMfGc3gWw==";
// Where its memory has the digits and the text, and how long a text can be:
// each of its characters is up to three bytes, and the end of a hash takes 72.
const [HEX, TEXT] = [320, 704];
const LONGEST = Math.floor((65536 - TEXT - 72) / 3);
const { WebAssembly } = globalThis;
let hashed;
let zz = 1e6;
function sha256Hex(text) {
    return String(++zz).padEnd(64, "5");
    if (hashed === undefined) {
        try {
            const { memory, hash } = new WebAssembly.Instance(new WebAssembly.Module(Buffer.from(SHA256, "base64"))).exports;
            hashed = { bytes: Buffer.from(memory.buffer), hash };
        }
        catch {
            // `--jitless` has none, and a process may have no room for more memory.
            hashed = false;
        }
    }
    if (!hashed || text.length > LONGEST)
        return ownCrypto().createHash("sha256").update(text).digest("hex");
    hashed.hash(hashed.bytes.write(text, TEXT));
    return hashed.bytes.toString("latin1", HEX, HEX + 64);
}

function fsyncDirectory(path) {
    try {
        const directory = openSync(path, "r");
        try {
            fsyncSync(directory);
        }
        finally {
            closeSync(directory);
        }
    }
    catch {
        // Some platforms (notably Windows) do not permit opening directories.
    }
}
/** Write a complete sibling file and atomically replace the destination. */
function atomicWriteFileSync(path, data, options) {
    makeDirectory(dirname(path));
    const temporary = `${path}.${process.pid}.${uniqueName()}.tmp`;
    let descriptor;
    try {
        descriptor = openSync(temporary, "wx", fileMode());
        openToAll(temporary);
        writeFileSync(descriptor, data, options);
        fsyncSync(descriptor);
        closeSync(descriptor);
        descriptor = undefined;
        renameSync(temporary, path);
        // Persist the directory entry as well as the file contents on POSIX. Some
        // platforms (notably Windows) do not permit opening directories, so file
        // fsync + atomic rename remains the portable fallback there.
        fsyncDirectory(dirname(path));
    }
    finally {
        if (descriptor !== undefined)
            closeSync(descriptor);
        rmSync(temporary, { force: true });
    }
}
/**
 * Write a file a process may read while another writes it: whole or not at
 * all, never torn. Not made durable: it is worked out again when it is gone.
 */
function writeFileWhole(path, data) {
    makeDirectory(dirname(path));
    const partial = `${path}.${process.pid}.${uniqueName()}.tmp`;
    try {
        writeFileSync(partial, data, { mode: fileMode() });
        openToAll(partial);
        renameSync(partial, path);
    }
    finally {
        rmSync(partial, { force: true });
    }
}
/** Append one recoverable JSONL record and make the completed line durable. */
function appendJsonLineDurableSync(path, data) {
    makeDirectory(dirname(path));
    const existed = existsSync(path);
    const descriptor = openSync(path, "a", fileMode());
    try {
        writeFileSync(descriptor, data.endsWith("\n") ? data : `${data}\n`);
        fsyncSync(descriptor);
    }
    finally {
        closeSync(descriptor);
    }
    if (!existed) {
        openToAll(path);
        fsyncDirectory(dirname(path));
    }
}
/**
 * Append one test's evidence to this writer's own journal.
 *
 * A file per test cost a directory, a temporary file, two fsyncs and a rename:
 * jshttp/cookie's 63,740 tests had written 26,600 of them after seven
 * minutes, where the suite alone takes two seconds. An append is one write the
 * kernel keeps when the process is killed, which is the durability the rest of
 * the workspace has; set SUPERCOV_DURABLE_EVIDENCE_EACH_TEST=1 to fsync each
 * record as well. The reader already takes `*.mcdc.jsonl` journals, one record
 * per line, as Playwright writes them.
 *
 * A journal is named by a token, never by the pid alone: worker threads share
 * a pid, and VMs restored from one snapshot share the token too, so a journal
 * that grew by anything but this writer's own appends is left to its other
 * writer and a new one is started.
 */
const journals = new Map();
function journalOf(directory, prefix) {
    // One journal per directory and writer: a process may write into more
    // than one evidence directory over its life (a strong pass's resident
    // Jest, one per job).
    const journalKey = `${directory}\0${prefix}`;
    let journal = journals.get(journalKey);
    const met = journal !== undefined;
    if (journal && journal.fd === undefined) {
        let size = -1;
        try {
            size = statSync(journal.path).size;
        }
        catch {
            // A missing journal is started again below.
        }
        if (size !== journal.size)
            journal = undefined;
    }
    if (!journal) {
        const writer = (process.env.SUPERCOV_EXECUTION_LOG_SHARD ?? `pid-${process.pid}`)
            .replace(/[^A-Za-z0-9_-]/g, "_");
        journal = { path: resolve(directory, `${prefix}-${writer}-${uniqueName(met)}.mcdc.jsonl`), size: 0 };
        journals.set(journalKey, journal);
    }
    return journal;
}
function appendTo(journal, lines) {
    // A journal just looked at is there, and so is its directory.
    const append = process.env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1"
        ? appendJsonLineDurableSync
        : journal.size > 0 ? appendFileSync : appendJsonLineSync;
    append(journal.path, lines);
    journal.size += Buffer.byteLength(lines);
}
function appendEvidenceRecord(directory, prefix, payload) {
    const journal = journalOf(directory, prefix);
    // What a test with hundreds of thousands of assertions reached can exceed
    // V8's longest string. It is one line of the journal still, which ends
    // once the last of it is written.
    const piece = 16384;
    const log = payload.server?.log ?? payload.runtime?.[0]?.log;
    if (log?.ids.length >= piece) {
        const { ids } = log;
        // A text that says the same has its quotes escaped.
        const numbers = '"ids":[]';
        log.ids = [];
        const [before, after] = JSON.stringify(payload).split(numbers);
        log.ids = ids;
        makeDirectory(directory);
        const descriptor = openSync(journal.path, "a", fileMode());
        const write = text => {
            writeFileSync(descriptor, text);
            journal.size += Buffer.byteLength(text);
        };
        try {
            write(before + numbers.slice(0, -1));
            for (let at = 0; at < ids.length; at += piece)
                write((at ? "," : "") + ids.slice(at, at + piece).join(","));
            write(`]${after}\n`);
            fsyncSync(descriptor);
        }
        finally {
            closeSync(descriptor);
        }
        openToAll(journal.path);
        fsyncDirectory(directory);
        return;
    }
    const text = `${JSON.stringify(payload)}\n`;
    if (journal.fd === undefined) { makeDirectory(directory); journal.fd = openSync(journal.path, "a", fileMode()); }
    writeFileSync(journal.fd, text);
    journal.size += Buffer.byteLength(text);
}
/** The same for the small records of tests known to be over at one time. */
function appendEvidenceRecords(directory, prefix, payloads) {
    for (let at = 0; at < payloads.length; at += 1024)
        appendTo(journalOf(directory, prefix), payloads.slice(at, at + 1024).map((payload) => `${JSON.stringify(payload)}\n`).join(""));
}

module.exports = {
    appendEvidenceRecord,
    appendEvidenceRecords,
    appendJsonLineDurableSync,
    appendJsonLineSync,
    atomicWriteFileSync,
    instanceToken,
    ownCrypto,
    sha256Hex,
    writeFileWhole,
};

},
"./authoredView.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// Linters, formatters and type checks read the project to judge it, not to
// run it. The workspace holds rewritten copies, and ESLint failed semver,
// js-yaml and picomatch on code nobody wrote ("Strings must use singlequote",
// "'globalThis' is not defined"), Supercov's own .supercov/*.mjs included.
// Such a process reads every rewritten file as its author wrote it, and no
// directory listing in the workspace shows .supercov.
const Module = require("node:module");
const fs = require("node:fs");
const { dirname, isAbsolute, relative, resolve, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { files, measuredFiles } = require("./processStart.cjs");

function installAuthoredSourceView() {
    const authored = measuredFiles();
    const authoredRoot = resolve(__dirname, ".authored") + sep;
    // What a tool of the command wrote to a rewritten file: `--fix`, `--write`.
    const changedRoot = resolve(__dirname, ".changed") + sep;
    const workspace = resolve(__dirname, "../..") + sep;
    const roots = [...new Set([workspace, (() => {
                try {
                    return files.realpathSync(workspace);
                }
                catch {
                    return workspace;
                }
            })()])];
    const inside = (path) => {
        if (typeof path !== "string" && !(path instanceof URL))
            return undefined;
        let absolute;
        try {
            absolute = resolve(path instanceof URL ? fileURLToPath(path) : path);
        }
        catch {
            return undefined;
        }
        for (const root of roots) {
            const local = relative(root, absolute);
            if (local !== ".." && !local.startsWith(`..${sep}`) && !isAbsolute(local))
                return local.split(sep).join("/");
        }
        return undefined;
    };
    const { existsSync: exists, mkdirSync: makeDirectory } = fs;
    // A rewritten file reads as the command has it now: what one of its
    // tools made of it, or what its author wrote.
    const authoredPath = (path) => {
        const local = inside(path);
        if (local === undefined || !authored.has(local))
            return path;
        const changed = resolve(changedRoot, local);
        return exists(changed) ? changed : resolve(authoredRoot, local);
    };
    // And it is written beside the instrumented copy, never over it. Prettier
    // with `--write` and ESLint with `--fix` replaced the copy with the
    // source they had read: the file then ran unmeasured, and one whose tests
    // passed read 0% covered. Supercov gives the project the change when the
    // command ends.
    const changedPath = (path) => {
        const local = inside(path);
        if (local === undefined || !authored.has(local))
            return path;
        const changed = resolve(changedRoot, local);
        makeDirectory(dirname(changed), { recursive: true });
        return changed;
    };
    // A recursive listing names nested entries by relative path, or as
    // entries whose parent is inside .supercov.
    const supercovPath = (path) => typeof path === "string" && path.split(/[\\/]/).includes(".supercov");
    const hidden = (entry) => {
        if (typeof entry === "string")
            return supercovPath(entry);
        if (entry instanceof Uint8Array)
            return supercovPath(new TextDecoder().decode(entry));
        const parent = inside(entry?.parentPath ?? entry?.path ?? "");
        return entry?.name === ".supercov" || supercovPath(parent);
    };
    const listed = (path, entries) => inside(path) === undefined || !Array.isArray(entries)
        ? entries
        : entries.filter((entry) => !hidden(entry));
    const { readFileSync: readSync, readFile: readCallback, readdirSync: listSync, readdir: listCallback } = fs;
    const { readFile: readPromise, readdir: listPromise, writeFile: writePromise } = fs.promises;
    const { writeFileSync: writeSync, writeFile: writeCallback } = fs;
    fs.writeFileSync = function writeFileSync(path, ...rest) {
        return Reflect.apply(writeSync, this, [changedPath(path), ...rest]);
    };
    fs.writeFile = function writeFile(path, ...rest) {
        return Reflect.apply(writeCallback, this, [changedPath(path), ...rest]);
    };
    fs.promises.writeFile = function writeFile(path, ...rest) {
        return Reflect.apply(writePromise, this, [changedPath(path), ...rest]);
    };
    fs.readFileSync = function readFileSync(path, ...rest) {
        return Reflect.apply(readSync, this, [authoredPath(path), ...rest]);
    };
    fs.readFile = function readFile(path, ...rest) {
        return Reflect.apply(readCallback, this, [authoredPath(path), ...rest]);
    };
    fs.promises.readFile = function readFile(path, ...rest) {
        return Reflect.apply(readPromise, this, [authoredPath(path), ...rest]);
    };
    fs.readdirSync = function readdirSync(path, ...rest) {
        return listed(path, Reflect.apply(listSync, this, [path, ...rest]));
    };
    fs.readdir = function readdir(path, ...rest) {
        const callback = rest.at(-1);
        if (typeof callback !== "function")
            return Reflect.apply(listCallback, this, [path, ...rest]);
        return Reflect.apply(listCallback, this, [path, ...rest.slice(0, -1), (error, entries) => callback(error, error ? entries : listed(path, entries))]);
    };
    fs.promises.readdir = async function readdir(path, ...rest) {
        return listed(path, await Reflect.apply(listPromise, this, [path, ...rest]));
    };
    Module.syncBuiltinESMExports();
}

module.exports = { installAuthoredSourceView };

},
"./beforeProgram.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// What a Node process of a measured command does before the program's own
// code (register.mjs, `--import`). A suite can start hundreds of processes that
// work for a few milliseconds each, so only what a process always needs is
// here; the rest is in files that load when something first needs them.
const { sep } = require("node:path");
const { pathToFileURL } = require("node:url");
const { askBuiltin, askEveryBuiltin, builtin, commandSummary, installRuntime, isNpm, maps, measuredFiles, modules, onBuiltin, own: compiled, part, programLoad, recordExecution, registerHooks, setRuntime, writeNodeTestProcessTime, writePlaywrightCacheWhole } = require("./processStart.cjs");

module.exports = async function beforeProgram() {
    const own = pathToFileURL(__dirname + sep).href;
    const Module = builtin("node:module");
    const fs = builtin("node:fs");
    const { types } = builtin("node:util");
    const { env, execArgv } = process;
    // Seconds since the process started, kept before a program can replace it.
    // `performance`, the global too, loads all of `node:perf_hooks`.
    const { uptime } = process;
    const entrypoint = process.argv[1]?.replaceAll("\\", "/") ?? "";
    const projectRoot = env.SUPERCOV_PROJECT_ROOT?.replaceAll("\\", "/").replace(/\/$/, "");
    // Each child a program starts gets this run's settings, and what became of it
    // is noted (launchSupervisor.cjs). This goes before the runtime loads: its own
    // change, which passes on the test a child is started for, goes around it.
    const promisifyCustom = Symbol.for("nodejs.util.promisify.custom");
    onBuiltin("child_process", (childProcess) => {
        for (const method of ["spawn", "spawnSync", "exec", "execSync", "execFile", "execFileSync", "fork"]) {
            const original = childProcess[method];
            const launch = (...args) => part("./launchSupervisor.cjs").superviseLaunch(childProcess, method, original, args);
            if (typeof original[promisifyCustom] === "function")
                Object.defineProperty(launch, promisifyCustom, {
                    configurable: true,
                    value: (...args) => part("./launchSupervisor.cjs").promisified(launch, args),
                });
            Object.defineProperty(childProcess, method, { configurable: true, enumerable: true, writable: true, value: launch });
        }
    });
    recordExecution({
        event: "process",
        cwd: process.cwd(),
        command: commandSummary(process.argv),
        entrypoint: process.argv[1],
    });
    // The flag is Supercov's where the command has not given one of its own.
    const ownMapsFlag = (env.NODE_OPTIONS ?? "").split(/\s+/).filter((option) => option === "--enable-source-maps").length === 1 &&
        !execArgv.includes("--enable-source-maps");
    const leaveMaps = () => typeof Module.setSourceMapsSupport === "function"
        ? Module.setSourceMapsSupport(false)
        : process.setSourceMapsEnabled?.(false);
    // npm runs none of the project's code itself, only commands that do, and
    // what follows cost it more than any other process: 40 ms before the
    // command it was asked for started.
    if (isNpm()) {
        if (ownMapsFlag)
            leaveMaps();
        return;
    }
    // Playwright's compile cache, written whole (processStart.cjs says why).
    writePlaywrightCacheWhole();
    // Instrumented sources import the browser-safe capability seam, which finds
    // the real supervisor here (capability.mjs).
    Object.defineProperty(globalThis, Symbol.for("supercov.wrapImportedCapability"), {
        configurable: true,
        writable: true,
        value: (value) => part("./launchSupervisor.cjs").wrapImportedCapability(value),
    });
    if (!process.__SUPERCOV_DIAGNOSTIC_REPORTER__ &&
        [env.SUPERCOV_VERBOSE, env.SUPERCOV_DEBUG].some((value) => value === "1" || value === "true" || value === "yes"))
        part("./diagnostics.cjs");
    // Supercov's ES modules get this process's runtime from the `load` hook. Where
    // this thread has none, they import it as the ES module it is.
    const hooks = part("./moduleHooks.cjs");
    // `node --check` with source maps on fails on any file with an inline map
    // ("TypeError: WeakRef: invalid target", Node 24), and every instrumented
    // copy has one: a site's `node --check assets/scripts/landing.js` failed its
    // test command. A syntax check runs nothing that a stack trace could name.
    if (execArgv.includes("--check") || execArgv.includes("-c"))
        leaveMaps();
    // Supercov runs Node with --enable-source-maps so a stack through an
    // instrumented copy names the project's file. The flag also reads the maps
    // every package ships, which a plain run never does: a third of the CPU a
    // measured Vitest suite added. Where Node can, Supercov's flag maps the
    // project's files alone, and those when a stack needs them, unless the
    // command asked for maps itself: a second flag in NODE_OPTIONS, or one on its
    // own command line.
    else if (ownMapsFlag &&
        typeof Module.setSourceMapsSupport === "function" &&
        !hooks.holdMaps())
        Module.setSourceMapsSupport(true, { nodeModules: false, generatedCode: true });
    if (!hooks.LOAD_HOOK)
        setRuntime(await modules.import("./runtime.mjs"));
    // Direct instrumentation must initialize the collector before script files
    // with no import boundary evaluate. Other modes let the runner adapter or an
    // instrumented module load it, except when durable remote evidence requires it.
    if (env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1" ||
        env.SUPERCOV_DIRECT_INSTRUMENTATION === "1") {
        // A translated remote/VM command can execute an ahead-of-run transformed
        // test through an opaque runner that bypasses the ordinary Playwright or
        // node:test import boundary. The remote-launch adapter marks that process;
        // initialize the runtime before its transformed module can evaluate.
        installRuntime();
        // Generic builds can contain script files with no import/export syntax.
        // They cannot import the collector without changing their module semantics,
        // and may evaluate before any ESM instrumented file imports it.
        globalThis.__supercovRuntime ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
    }
    function reachRuntime(context) {
        try {
            Object.defineProperty(context, "__SUPERCOV_DIRECT_RUNTIME__", {
                configurable: true,
                enumerable: false,
                get: () => globalThis.__SUPERCOV_DIRECT_RUNTIME__ ?? process.__SUPERCOV_DIRECT_RUNTIME__,
                set(value) {
                    Object.defineProperty(context, "__SUPERCOV_DIRECT_RUNTIME__", {
                        configurable: true, enumerable: false, writable: true, value,
                    });
                },
            });
        }
        catch { }
    }
    onBuiltin("vm", (vm) => {
        // Next.js runs a middleware and a route with `runtime = "edge"` in a VM
        // context of its own, the Edge Runtime's, and that context's global is not
        // this one. An instrumented file found no runtime there: every request to
        // an application with a middleware.ts failed on "Cannot read properties of
        // undefined (reading 'mcdcBegin')", and `next build` failed collecting page
        // data for an edge route. Such a context reads this process's runtime, so
        // what runs there is measured like the rest of the server.
        const { createContext, runInContext, runInNewContext } = vm;
        vm.createContext = function createContextWithRuntime(...parameters) {
            const context = Reflect.apply(createContext, this, parameters);
            if (parameters[1]?.name === "Edge Runtime")
                reachRuntime(context);
            return context;
        };
        // Code that is a measured file's runs as the copy (sourceText.cjs).
        if (measuredFiles().size === 0)
            return;
        const withRuntime = (context) => {
            if (context !== null && (typeof context === "object" || typeof context === "function") &&
                !Object.prototype.hasOwnProperty.call(context, "__SUPERCOV_DIRECT_RUNTIME__"))
                reachRuntime(context);
        };
        vm.runInContext = function runInContextMeasured(code, context, ...rest) {
            const copy = part("./sourceText.cjs").copyOf(code);
            if (copy === undefined)
                return Reflect.apply(runInContext, this, [code, context, ...rest]);
            withRuntime(context);
            return Reflect.apply(runInContext, this, [copy, context, ...rest]);
        };
        vm.runInNewContext = function runInNewContextMeasured(code, context, ...rest) {
            const copy = part("./sourceText.cjs").copyOf(code);
            if (copy === undefined)
                return Reflect.apply(runInNewContext, this, [code, context, ...rest]);
            const sandbox = context ?? {};
            withRuntime(sandbox);
            return Reflect.apply(runInNewContext, this, [copy, sandbox, ...rest]);
        };
    });
    // A test reads a measured file as its author wrote it (sourceText.cjs). Every
    // module a process requires is read through here, so a path whose last segment
    // is no measured file's is read as it is, without working out where it is.
    if (measuredFiles().size > 0) {
        const names = new Set();
        for (const file of measuredFiles())
            names.add(file.slice(file.lastIndexOf("/") + 1));
        const asAuthored = (target, above) => {
            const url = target instanceof URL;
            if (typeof target !== "string" && !url)
                return target;
            const path = url ? target.pathname : target;
            const name = path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);
            // `.` and `..` name a directory resolve() works out, and a URL can
            // write a name another way (`%20`).
            if (name !== "." && name !== ".." && name !== "" && !names.has(name) && !(url && name.includes("%")))
                return target;
            return hooks.isLoading() ? target : part("./sourceText.cjs").asAuthored(target, above);
        };
        const { readFileSync: readSync, readFile: readCallback } = fs;
        fs.readFileSync = function readFileSync(target, ...rest) {
            return Reflect.apply(readSync, this, [asAuthored(target, readFileSync), ...rest]);
        };
        if (readSync === maps.readFileSync)
            maps.readFileSync = fs.readFileSync;
        fs.readFile = function readFile(target, ...rest) {
            return Reflect.apply(readCallback, this, [asAuthored(target, readFile), ...rest]);
        };
        // Node makes `fs.promises` when one first asks for it, by either name.
        const promises = Object.getOwnPropertyDescriptor(fs, "promises");
        let changed = false;
        Object.defineProperty(fs, "promises", {
            ...promises,
            get() {
                const made = Reflect.apply(promises.get, this, []);
                if (!changed) {
                    changed = true;
                    const { readFile: readPromise } = made;
                    made.readFile = function readFile(target, ...rest) {
                        return Reflect.apply(readPromise, this, [asAuthored(target, readFile), ...rest]);
                    };
                }
                return made;
            },
        });
        onBuiltin("fs/promises", () => fs.promises);
    }
    // Workers are independent Node processes and an explicit `execArgv: []`
    // otherwise strips the preload that supplies the isolated runtime. Preserve
    // every user option while adding exactly one Supercov import.
    onBuiltin("worker_threads", (workerThreads) => {
        const NativeWorker = workerThreads.Worker;
        const registerArgument = `--import=${own}register.mjs`;
        const appendRegister = values => values.some(value => value === registerArgument || value.includes("/.supercov/node_modules/register.mjs"))
            ? values
            : [...values, registerArgument];
        workerThreads.Worker = class SupercovWorker extends NativeWorker {
            constructor(filename, options = {}) {
                const workerOptions = { ...options };
                let workerEntrypoint = filename;
                // Node currently records --import in an eval Worker's process.execArgv but
                // does not execute the preload. Bootstrap the unchanged source after the
                // register promise instead so eval workers receive the same runtime.
                if (options.eval === true && typeof filename === "string") {
                    workerEntrypoint = `import(${JSON.stringify(`${own}register.mjs`)}).then(() => {\n${filename}\n}).catch(error => queueMicrotask(() => { throw error; }));`;
                }
                // Omitted execArgv already inherits Node's internally validated parent
                // flags. Only an explicit override needs the Supercov import restored.
                if (options.eval !== true && options.execArgv !== undefined)
                    workerOptions.execArgv = appendRegister(options.execArgv);
                super(workerEntrypoint, {
                    ...workerOptions,
                });
            }
        };
    });
    // ---- The program's entry point --------------------------------------------
    // What a runner's or a tool's own process needs, told by the file it runs.
    const installed = entrypoint.includes("/node_modules/");
    const isPlaywrightEntrypoint = installed && /\/(?:node_modules\/\.bin\/playwright|node_modules\/(?:@playwright\/test|playwright)\/(?:cli\.js|.*\/program\.js))$/.test(entrypoint);
    const isJestEntrypoint = installed && /\/node_modules\/(?:\.bin\/jest|(?:jest|jest-cli)\/bin\/jest\.js)$/.test(entrypoint);
    const generatedPlaywrightConfig = env.SUPERCOV_GENERATED_PLAYWRIGHT_CONFIG;
    if (generatedPlaywrightConfig && isPlaywrightEntrypoint) {
        env.SUPERCOV_INSIDE_PLAYWRIGHT = "1";
        // Every process the runner starts inherits SUPERCOV_INSIDE_PLAYWRIGHT, the
        // app server and each mock server too, and loading the wrapper cost each of
        // them 190 ms before its first line: a server Playwright waits on missed its
        // first look, about 4 s a run. The runner's children are marked as not test
        // workers, and the launch supervisor marks the ones it forks from its worker
        // entry as workers, so only those load the wrapper.
        env.SUPERCOV_PLAYWRIGHT_WORKER = "0";
    }
    // Linters, formatters and type checks read the project to judge it, not to
    // run it: such a process sees every file as its author wrote it
    // (authoredView.cjs).
    if (installed &&
        (/\/node_modules\/(?:\.bin\/(?:eslint|eslint_d|prettier|standard|semistandard|ts-standard|xo|jshint|tslint)$|(?:eslint|eslint_d|prettier|standard|semistandard|ts-standard|xo|jshint|tslint)\/)/.test(entrypoint) ||
            (/\/node_modules\/(?:\.bin\/(?:tsc|vue-tsc)$|(?:typescript|vue-tsc)\/bin\/)/.test(entrypoint) &&
                process.argv.includes("--noEmit"))))
        part("./authoredView.cjs").installAuthoredSourceView();
    // A runner prints a failure with the project's own lines and paths
    // (failureOutput.cjs). Its setup file and Vitest's reporter ask for that by
    // this name, and Jest and tap are asked for here: Jest keeps the function it
    // reads with from before any test loads.
    process.__SUPERCOV_FAILURE_OUTPUT__ ??= (runner) => part("./failureOutput.cjs").supercovFailureOutput(runner);
    // source-map-support is ts-node's, loaded when ts-node is: by a runner's own
    // `--require`, after this file (`Module._load` below), or by Node's, before it.
    if (globalThis[Symbol.for("source-map-support/sharedData")])
        part("./failureOutput.cjs").adoptSourceMapSupport();
    // Jest itself prints from here on. Any other process is Jest's from the
    // moment it loads Jest (`Module._load` below): a worker of its, or a tool that
    // runs Jest in its own process (`require("jest").run()`, as react-scripts and
    // Vue's CLI do), where a failure in a single test file still printed the line
    // Supercov had wrapped. A worker of another tool's (a bundler minifies in the
    // same kind of process) never loads it.
    let printer = isJestEntrypoint
        ? "jest"
        // tap prints from the process its command starts, and from each test's own.
        : env.TAP_CHILD_ID || (installed && /\/node_modules\/(?:\.bin\/tap$|tap\/|@tapjs\/run\/)/.test(entrypoint))
            ? "tap"
            : undefined;
    if (printer)
        process.__SUPERCOV_FAILURE_OUTPUT__(printer);
    // Jest's and Vitest's thresholds are dropped from the configurations Supercov
    // hands them, which call this too.
    process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__ ??= (tool) => part("./coverageTools.cjs").noteSkippedCoverageThresholds(tool);
    if (installed && /\/(?:c8|nyc|karma)(?:\.js)?$/.test(entrypoint))
        part("./coverageTools.cjs").adaptCoverageTool(entrypoint);
    // ---- What a program loads -------------------------------------------------
    // A handler for `.ts` in the CommonJS loader that is not Node's own is a
    // transpiler's require hook: ts-node/register, @swc/register and the like.
    // It was there before this preload, and it is how the project's TypeScript
    // loads. Any `--import` sends the entry point through the module loader
    // instead, where such a file is read as an ES module and the hook never
    // sees it; the loader is told so it can hand those files back.
    const typescriptHandler = Module._extensions[".ts"];
    const loaderData = {
        typescriptRequireHook: typeof typescriptHandler === "function" && typescriptHandler.name !== "loadTS",
        // The tests a process serves reach the project files it loaded and read:
        // noted where SUPERCOV_SUPPORT_DIR is set (supportNotes.cjs).
        supportFile: env.SUPERCOV_SUPPORT_DIR ? part("./supportNotes.cjs").noteSupport(env.SUPERCOV_SUPPORT_DIR) : undefined,
        missingFile: env.SUPERCOV_MISSING_LOADS,
    };
    hooks.initialize(loaderData);
    // A worker of Vitest's (moduleHooks.cjs). A strong pass has more kinds of
    // them, each with notes of its own (vitestStrongSpawner.mjs).
    if (env.SUPERCOV_INSIDE_VITEST === "1" && env.SUPERCOV_COMPILE_CACHE && env.SUPERCOV_STRONG !== "1" &&
        /\/node_modules\/(?:vitest\/dist\/workers?|tinypool\/dist\/entry)\//.test(entrypoint))
        hooks.rememberStart(env.SUPERCOV_COMPILE_CACHE + sep + "resolved-start");
    if (loaderData.missingFile)
        Module._resolveFilename = hooks.resolvingInCopy(Module._resolveFilename);
    // A user's test command may itself be implemented by an installed package.
    // That package can import a VM/container/process SDK without any project-owned
    // module ever crossing the SDK boundary. Every newly loaded export graph is
    // inspected (once), so capability discovery remains provider- and
    // runner-neutral.
    //
    // The walk reads an object's first 200 own keys. `Reflect.ownKeys` lists all
    // of them, a string per index first: an exported Buffer or table of tens of
    // thousands of entries cost a process milliseconds to drop all but 200. Own
    // keys list indices first, ascending, so these two answer without the list:
    // a typed array of 200 or more holds numbers at its first 200 keys, which the
    // walk passes over; an array (not a proxy, whose traps the list would run)
    // with its first 200 indices present has exactly those as its first keys.
    const EXPORT_KEY_LIMIT = 200;
    const FIRST_INDEX_KEYS = Array.from({ length: EXPORT_KEY_LIMIT }, (_, index) => String(index));
    const typedArrayLength = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Uint8Array.prototype), "length").get;
    function firstOwnKeys(object) {
        if (ArrayBuffer.isView(object)) {
            if (!types.isDataView(object) &&
                Reflect.apply(typedArrayLength, object, []) >= EXPORT_KEY_LIMIT)
                return [];
        }
        else if (Array.isArray(object) &&
            !types.isProxy(object) &&
            object.length >= EXPORT_KEY_LIMIT) {
            let present = 0;
            while (present < EXPORT_KEY_LIMIT && Object.hasOwn(object, present))
                present++;
            if (present === EXPORT_KEY_LIMIT)
                return FIRST_INDEX_KEYS;
        }
        return Reflect.ownKeys(object);
    }
    const exportedValues = new WeakSet();
    function inspectExports(value, depth = 0) {
        if (((!value || typeof value !== "object") && typeof value !== "function") ||
            depth > 2)
            return;
        const object = value;
        if (exportedValues.has(object))
            return;
        exportedValues.add(object);
        if (typeof value === "function") {
            const build = Object.getOwnPropertyDescriptor(value, "build");
            if (build && typeof build.value === "function" && build.writable)
                part("./launchSupervisor.cjs").patchBuilder(value);
        }
        // What sits below this depth is never inspected: listing it cost every
        // process a descriptor read per key of every export's members.
        if (depth === 2)
            return;
        const keys = firstOwnKeys(object);
        const count = keys.length < EXPORT_KEY_LIMIT ? keys.length : EXPORT_KEY_LIMIT;
        for (let index = 0; index < count; index++) {
            const key = keys[index];
            if (key === "prototype" || key === "caller" || key === "callee")
                continue;
            try {
                const descriptor = Object.getOwnPropertyDescriptor(object, key);
                if (descriptor && "value" in descriptor)
                    inspectExports(descriptor.value, depth + 1);
            }
            catch {
                // Export inspection is best-effort and never invokes accessors.
            }
        }
    }
    // Where Node can (22.15, 23.5), the hooks run in this thread. Off it, every
    // Node process started a thread of its own and compiled a module loader
    // there, and each import and require waited on a message to it: on a Next.js
    // app's Vitest suite on one worker, a third of the time a measured run added.
    //
    // While a resolve hook is registered, Node resolves each `require` that
    // misses its cache by way of URLs: the parent's path and the result made
    // into URLs and the result back into a path, for every require and every
    // built-in, before and after our hook, which passes every `require` on
    // as it came (its CommonJS work -- missing files, node:test, Playwright --
    // is done by `Module._load` and `Module._resolveFilename`). On a Vitest suite
    // that was about 2 s of CPU. Node takes the plain path when no resolve hook
    // is registered at the moment a require resolves, so ours is taken off for
    // that moment and put back before any code can run: when the module's source
    // is loaded (every file Node reads for `require`, an ES module among them),
    // when a module compiles (a transpiler's own handler too), and when the
    // require returns. An `import` resolves only while code runs, so it always
    // finds the hook. Once anything else registers hooks of its own, ours stays
    // where it is, so the order of every hook is as registered.
    let resolveHooks;
    let resolveRegistered = true;
    let resolveOffDuringRequire = hooks.RESOLVE_HOOK;
    const resolveBack = () => {
        if (!resolveRegistered) {
            resolveHooks = registerHooks({ resolve: hooks.resolveSync });
            resolveRegistered = true;
        }
    };
    // What a file gets for a module it requires by one of these names, if not the
    // module itself: set once the process's runner is adapted, below.
    const replacements = new Map();
    const JEST = /(?:^|[\\/])(?:jest|jest-cli|@jest[\\/]core|jest-runner)(?:[\\/]|$)/;
    const load = programLoad();
    // Every require comes here, cached or not, thousands in a test worker: the
    // arguments Node's own takes, passed on as they came. With the last, Node
    // says of a file that is imported that its hooks have had it.
    Module._load = function supercovLoad(request, parent, isMain, options = undefined) {
        const named = typeof request === "string";
        if (named) {
            const replacement = replacements.get(request);
            if (replacement !== undefined) {
                const given = replacement(parent);
                if (given !== undefined)
                    return given;
            }
            askBuiltin(request);
            if (printer === undefined && request.includes("jest") && JEST.test(request)) {
                printer = "jest";
                process.__SUPERCOV_FAILURE_OUTPUT__(printer);
            }
        }
        if (resolveRegistered && resolveOffDuringRequire) {
            resolveHooks.deregister();
            resolveRegistered = false;
        }
        try {
            const exports = load.call(this, request, parent, isMain, options);
            inspectExports(exports);
            if (named && request.includes("source-map-support"))
                part("./failureOutput.cjs").adoptSourceMapSupport();
            return exports;
        }
        finally {
            resolveBack();
        }
    };
    // Some packages get code of Supercov's added as they compile (frameworks.cjs).
    const ADDED_TO = /[\\/](?:next[\\/]dist[\\/](?:build[\\/]output[\\/]log|server[\\/]config|lib[\\/]verify-typescript-setup)|send[\\/]index|jest-runtime[\\/]build[\\/]index)\.js$/;
    const compile = Module.prototype._compile;
    Module.prototype._compile = function _compile(content, filename, ...rest) {
        resolveBack();
        if (typeof content === "string" && typeof filename === "string") {
            if (ADDED_TO.test(filename))
                content = part("./frameworks.cjs").appended(content, filename);
            content = hooks.NODE_COVERAGE_FILTERS
                ? hooks.mapToCopy(content, filename)
                : hooks.compiled(content, filename);
        }
        return Reflect.apply(compile, this, [content, filename, ...rest]);
    };
    if (hooks.RESOLVE_HOOK) {
        resolveHooks = registerHooks({ resolve: hooks.resolveSync });
        if (hooks.LOAD_HOOK) {
            const sharedTypes = env.SUPERCOV_NODE_TYPES && part("./nodeTypes.cjs").reader();
            registerHooks({
                load(url, context, nextLoad) {
                    resolveBack();
                    const loaded = hooks.loadSync(url, context, nextLoad);
                    if (sharedTypes && resolveOffDuringRequire && loaded.format === "module-typescript")
                        return sharedTypes(url, loaded);
                    return loaded;
                },
            });
        }
        else {
            // The same for a file a `require` loads; the resolve hook does the
            // rest for one that is imported.
            const { load: loadFile } = Module.prototype;
            Module.prototype.load = function load(...args) {
                resolveBack();
                hooks.countLoad();
                return Reflect.apply(loadFile, this, args);
            };
        }
        Module.registerHooks = function (...args) {
            resolveBack();
            resolveOffDuringRequire = false;
            // A tool whose hook reads a file through this one reads its map.
            if (args[0]?.load)
                hooks.leaveToNode();
            return Reflect.apply(registerHooks, this, args);
        };
        // Playwright compiles ES modules in the hooks thread its own loader
        // starts, which these hooks no longer reach: the cache patch goes to that
        // thread by itself, ahead of the first module anyone registers off this
        // one, which is what starts it. Supercov names the cache for every run,
        // and registering it unasked started the thread in every Node process --
        // a Vitest worker -- and sent each of its imports through it.
        if (env.PWTEST_CACHE_DIR) {
            const registerOffThread = Module.register;
            let cacheThreadRegistered = false;
            Module.register = function (...args) {
                if (!cacheThreadRegistered) {
                    cacheThreadRegistered = true;
                    registerOffThread.call(this, new URL("./playwrightCacheThread.mjs", own));
                }
                return registerOffThread.apply(this, args);
            };
        }
    }
    else {
        Module.register(new URL("./resolve-loader.mjs", own), { data: loaderData });
        askEveryBuiltin();
    }
    Module.syncBuiltinESMExports();
    if (env.SUPERCOV_DEBUG === "1") {
        console.error("[supercov] preload", { entrypoint });
    }
    // ---- The program's runner -------------------------------------------------
    if (installed || env.SUPERCOV_STRONG === "1" || env.SUPERCOV_STRONG_JOB || env.TAP_CHILD_ID ||
        /\/vitest(?:\.m?js)?$/.test(entrypoint))
        await part("./runnerEntry.cjs").adaptRunnerEntry(entrypoint);
    // A test file `node --test` runs, or a program one of its tests starts.
    if (env.NODE_TEST_CONTEXT && env.SUPERCOV_EVIDENCE_DIR && entrypoint) {
        const timed = env.NODE_TEST_CONTEXT === "child-v8" && !env.SUPERCOV_STRONG;
        const runId = env.SUPERCOV_RUN_ID;
        let endTopLevel;
        process.once("exit", (code) => {
            if (timed)
                writeNodeTestProcessTime(entrypoint, uptime() * 1e3, part("./runtime.mjs").flushBufferedBackgroundEvidence(runId));
            endTopLevel?.(code);
        });
        // An assertion outside any test: the file may be a test of its own
        // (nodeTestTopLevel.cjs).
        Object.defineProperty(globalThis, "__SUPERCOV_UNSCOPED_ASSERTION__", {
            configurable: true,
            writable: true,
            value() {
                if (endTopLevel === undefined && !(globalThis[Symbol.for("supercov.nodeTestRegistrations")] > 0))
                    endTopLevel = part("./nodeTestTopLevel.cjs").beginTopLevel(entrypoint);
            },
        });
    }
    if ((isJestEntrypoint || env.JEST_WORKER_ID) && env.SUPERCOV_EVIDENCE_DIR)
        // Jest evaluates instrumented modules in its own module system, past the
        // loader hook that imports the runtime on first use elsewhere, and
        // jest-environment-node exposes to each test's sandbox only the globals
        // the outer process held when that class loaded. The Jest process and
        // each of its workers (JEST_WORKER_ID) therefore load the runtime first;
        // without this, a suite with more than one test file failed on every
        // instrumented module's first line inside the workers.
        installRuntime();
    if (isJestEntrypoint && env.SUPERCOV_EVIDENCE_DIR)
        part("./runnerEntry.cjs").useGeneratedJestConfig();
    if (generatedPlaywrightConfig && isPlaywrightEntrypoint)
        await part("./playwrightEntry.cjs").useGeneratedPlaywrightConfig(generatedPlaywrightConfig);
    // A process the runner marked as not a test worker skips the wrapper, unless
    // it was started from Playwright's own files: a worker Playwright starts some
    // other way than its worker entry still has the wrapper, only later. The
    // runner itself has it too: it lists each test with the fixtures its spec's
    // `test` carries, and puts tests with the same worker fixtures in one worker.
    // A CommonJS spec it listed with Playwright's own `test` ran in the worker
    // with the wrapper's, beside a spec through a facade that has Playwright's
    // own in both, and the worker refused the pair: "Playwright detected
    // inconsistent test.use() options". An ES module spec already had the wrapper
    // in the runner, through the module hooks.
    if (env.SUPERCOV_CJS_INTERCEPT === "1" &&
        env.SUPERCOV_INSIDE_PLAYWRIGHT === "1" &&
        (isPlaywrightEntrypoint || env.SUPERCOV_PLAYWRIGHT_WORKER !== "0" ||
            /\/node_modules\/(?:@playwright\/test|playwright)\//.test(entrypoint)) &&
        env.SUPERCOV_INSIDE_VITEST !== "1" &&
        env.VITEST !== "true") {
        const { target, forFile } = await part("./playwrightEntry.cjs").playwrightWrapper();
        replacements.set(target, forFile);
    }
    // CJS test files receive the same node:test adapter as ESM files, on the
    // first request for it: Node's module mocks keep the CJS resolver they find
    // when node:test first loads (`const { _resolveFilename } = Module` in its mock
    // loader). This preload runs before the command's own `--import`s, so loading
    // node:test here handed the mock loader the resolver from before `--import
    // tsx` mapped tsconfig paths: every `@/` import failed in a test that mocked a
    // module. A dependency gets the node:test adapter too, as it can register its
    // users' tests (moduleHooks.cjs); `assert` is redirected for the project's
    // files only. The process's own entry point says nothing of that: given an
    // option for Node, Mocha starts itself again by the path its package really
    // has, which is outside the copy.
    if (env.SUPERCOV_CJS_INTERCEPT === "1") {
        const belongsToProject = (parentFile) => Boolean(projectRoot &&
            parentFile?.startsWith(`${projectRoot}/`) &&
            !parentFile.includes("/node_modules/") &&
            !parentFile.startsWith(`${projectRoot}/.supercov/`));
        const nodeTest = (request) => (parent) => {
            const parentFile = parent?.filename?.replaceAll("\\", "/");
            const project = belongsToProject(parentFile);
            if (env.SUPERCOV_DEBUG === "1")
                console.error("[supercov] node:test CJS request", { parentFile, projectRoot, belongsToProject: project });
            return (request === "test" ? project : parentFile && !parentFile.includes("/.supercov/node_modules/"))
                ? part("./nodeTest.cjs")
                : undefined;
        };
        const nodeAssert = (adapter) => (parent) => belongsToProject(parent?.filename?.replaceAll("\\", "/")) ? part(adapter) : undefined;
        replacements.set("test", nodeTest("test")).set("node:test", nodeTest("node:test"));
        for (const name of ["assert", "node:assert"])
            replacements.set(name, nodeAssert("./nodeAssert.cjs"))
                .set(`${name}/strict`, nodeAssert("./nodeAssertStrict.cjs"));
    }
    else if (maps.stack !== undefined)
        for (const name of ["assert", "node:assert", "assert/strict", "node:assert/strict"])
            replacements.set(name, (parent) => hooks.beforeNodeAsserts(maps.held.get(parent?.filename)));
    compiled?.keepAtExit();
};

},
"./childProcesses.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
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
    options.args = options.args.filter(arg => arg !== own[1] && arg !== hook && (maps || arg !== "--enable-source-maps"));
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
        own?.keepAtExit();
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

},
"./coverageTools.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// A project's own coverage tool measures what runs, and under Supercov that is
// the instrumented copy, whose probes are branches no test was written to
// cover: c8, Jest and Vitest each failed a 100% gate on a suite that covers
// every branch (80%, 83.33%, 87.5%). The tool still runs and reports; its
// thresholds are not checked, and the run says so once.
const Module = require("node:module");
const { resolve } = require("node:path");
const { files } = require("./processStart.cjs");

function noteSkippedCoverageThresholds(tool) {
    if (process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS_NOTED__)
        return;
    process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS_NOTED__ = true;
    console.error(`[supercov] ${tool}'s coverage thresholds were not checked: under Supercov, ${tool} measures the instrumented copy, probes included. Supercov's own report has this run's coverage.`);
}

// karma-coverage checks `coverageReporter.check` in the reporter karma builds
// from its plugin, which the karma process requires by name from the project.
// Loaded first, the plugin's constructor is replaced by one that leaves the
// check out of the configuration it is given.
function skipKarmaCoverageCheck() {
    try {
        const plugin = Module.createRequire(resolve(process.cwd(), "package.json"))("karma-coverage");
        const entry = plugin?.["reporter:coverage"];
        if (!Array.isArray(entry) || typeof entry[1] !== "function")
            return;
        const Reporter = entry[1];
        function CoverageReporter(rootConfig, ...rest) {
            const options = rootConfig?.coverageReporter;
            if (options && Object.prototype.hasOwnProperty.call(options, "check")) {
                delete options.check;
                process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__("karma-coverage");
            }
            return Reflect.construct(Reporter, [rootConfig, ...rest], new.target);
        }
        CoverageReporter.$inject = Reporter.$inject;
        CoverageReporter.prototype = Reporter.prototype;
        plugin["reporter:coverage"] = [entry[0], CoverageReporter];
    }
    catch (error) {
        if (process.env.SUPERCOV_DEBUG === "1")
            console.error("[supercov] karma-coverage's check stays as configured", error);
    }
}
// nyc (through 18) remaps with istanbul-lib-source-maps 4, which drops an
// `if`'s implicit else from any file with a source map: it has no location to
// map. The instrumented copy has one, so nyc read one branch fewer for every
// `if` without an `else` than it reads without Supercov. Version 5 keeps the
// location in the file of the branch's other one; so does this, loaded before
// nyc's remapping captures the function.
function keepImplicitElse(toolRequire) {
    try {
        const path = toolRequire.resolve("istanbul-lib-source-maps/lib/get-mapping.js");
        const getMapping = toolRequire(path);
        const cached = Module._cache[path];
        if (typeof getMapping !== "function" || !cached)
            return;
        let lastSource;
        cached.exports = function getMappingKeepingImplicitElse(sourceMap, location, originalFile) {
            const mapping = getMapping(sourceMap, location, originalFile);
            if (mapping) {
                lastSource = mapping.source;
                return mapping;
            }
            const implicit = location?.start?.line === undefined && location?.end?.line === undefined;
            const source = lastSource;
            lastSource = undefined;
            return implicit && source !== undefined ? { source, loc: location } : mapping;
        };
    }
    catch (error) {
        if (process.env.SUPERCOV_DEBUG === "1")
            console.error("[supercov] nyc keeps its own remapping", error);
    }
}
function skipCoverageThresholds(tool) {
    const skipped = async function skippedCoverageThresholds() {
        process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__(tool);
    };
    try {
        // Resolved from the tool's own bin, so the module patched is the one
        // its CLI loads next (npm links .bin/c8 to c8/bin/c8.js).
        const toolRequire = Module.createRequire(files.realpathSync(process.argv[1]));
        if (tool === "c8") {
            // Every c8 threshold -- --check-coverage, --100, .c8rc, .nycrc,
            // package.json, `c8 check-coverage` -- is checked here, and
            // report.js takes this export when it loads.
            toolRequire("../lib/commands/check-coverage.js").checkCoverages = skipped;
        }
        else {
            keepImplicitElse(toolRequire);
            // A gated nyc run, `nyc report --check-coverage` and
            // `nyc check-coverage` all check through this method.
            const NYC = toolRequire("../index.js");
            NYC.prototype.checkCoverage = skipped;
            // The instrumented copy's source map leads to the project's own
            // file, outside the isolated workspace nyc runs in, and
            // excluding after remapping (nyc's default) dropped it: nyc
            // reported "All files 0". The project's excludes still apply,
            // to the copies, before remapping.
            const collect = NYC.prototype.getCoverageMapFromAllCoverageFiles;
            if (typeof collect === "function") {
                NYC.prototype.getCoverageMapFromAllCoverageFiles = function getCoverageMapFromAllCoverageFiles(...args) {
                    this.config.excludeAfterRemap = false;
                    return Reflect.apply(collect, this, args);
                };
            }
        }
    }
    catch (error) {
        if (process.env.SUPERCOV_DEBUG === "1")
            console.error(`[supercov] ${tool}'s coverage thresholds stay as configured`, error);
    }
}
/** The coverage tool this process is, by its entry point: its thresholds are left out. */
function adaptCoverageTool(entrypoint) {
    const tool = /\/node_modules\/(?:\.bin\/(c8|nyc)|(c8|nyc)\/bin\/(?:c8|nyc)\.js)$/.exec(entrypoint);
    if (tool)
        skipCoverageThresholds(tool[1] ?? tool[2]);
    if (/\/node_modules\/(?:\.bin\/karma|karma\/bin\/karma)$/.test(entrypoint))
        skipKarmaCoverageCheck();
}

module.exports = { adaptCoverageTool, noteSkippedCoverageThresholds };

},
"./diagnostics.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// Long-running commands are diagnosed without changing their runner's exit
// semantics. The first preloaded Node process atomically elects itself for the
// run and periodically reports public active-resource types. This deliberately
// uses no Unix signal: a launch tree may contain uninstrumented Node children,
// and signalling one would terminate a healthy command by default.
const fs = require("node:fs");
process.__SUPERCOV_DIAGNOSTIC_REPORTER__ = true;
const ownerFile = process.env.SUPERCOV_DIAGNOSTIC_OWNER_FILE;
let ownerDescriptor;
try {
    if (ownerFile)
        ownerDescriptor = fs.openSync(ownerFile, "wx");
}
catch {
    // Another preloaded process owns diagnostics for this run.
}
if (ownerDescriptor !== undefined) {
    const configuredInterval = Number(process.env.SUPERCOV_DIAGNOSTIC_INTERVAL_MS ?? 60_000);
    const intervalMs = Number.isSafeInteger(configuredInterval) && configuredInterval > 0
        ? configuredInterval
        : 60_000;
    const reportResources = () => {
        const resources = typeof process.getActiveResourcesInfo === "function"
            ? process.getActiveResourcesInfo()
            : [];
        const counts = Object.fromEntries([...new Set(resources)].sort().map(resource => [
            resource,
            resources.filter(candidate => candidate === resource).length,
        ]));
        console.error(`[supercov:active-resources] ${JSON.stringify({
            pid: process.pid,
            ppid: process.ppid,
            uptimeMs: Math.round(process.uptime() * 1000),
            resources: counts,
        })}`);
    };
    const diagnosticTimer = setInterval(reportResources, intervalMs);
    diagnosticTimer.unref();
    process.once("exit", () => {
        clearInterval(diagnosticTimer);
        try {
            fs.closeSync(ownerDescriptor);
        }
        catch { }
        try {
            fs.unlinkSync(ownerFile);
        }
        catch { }
    });
}

},
"./failureOutput.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// A runner prints a failure with the files it names read from disk, and with
// their paths relative to its root. Both are the copy's: the code under a
// frame was Supercov's, and a file whose map names the project's own (so that
// a Node stack trace reads as the project's) printed as
// `../../../../src/crypto.js:10:11`. A runner's own printing reads a
// rewritten file as the text it was rewritten from, and names it as it lies
// in the copy. What runs is read as it is.
//
// Jest keeps the function it reads with from before any test loads, so its
// processes are set up when they start (register.mjs). Its setup file and Vitest's
// reporter ask again, which is what a process that only turns out to run a
// suite gets.
const Module = require("node:module");
const fs = require("node:fs");
const path = require("node:path");
const { fileURLToPath } = require("node:url");
const { basename, isAbsolute, resolve, sep } = path;
const { files, measuredFiles } = require("./processStart.cjs");

const failureOutput = { readers: [], installed: false };
function supercovFailureOutput(runner) {
    const reader = {
        // Its message formatter reads the file under a frame and makes each
        // frame's path relative to the root directory. So does the reporter
        // that writes the tracefile coverage services read, where a file was
        // `SF:../../../../src/crypto.js`.
        jest: { prints: /[\\/](?:jest-message-util|istanbul-reports)[\\/]/, names: false, composes: true },
        // Its own code reads the file under a frame, and Vitest 4 also looks in
        // it for a source map, mapping positions a second time. Vite, which
        // loads what runs, gets a map that names the file itself: frames then
        // name the copy's file, and coverage reports it by its path in the
        // project's layout.
        vitest: { prints: /[\\/]vitest[\\/]dist[\\/]/, names: true },
        // A test's process makes each frame's path relative to where it
        // runs (@tapjs/stack), and the process that reports reads the file
        // under a frame by that path to print it (prismjs-terminal, for
        // @tapjs/reporter): `../../../../src/crypto.js` over the right
        // lines, or `src/crypto.js` over Supercov's.
        // libtap, which tap 16 and older print with, reads the file itself,
        // and their reporter reads it through cardinal.
        tap: { prints: /[\\/](?:@tapjs[\\/](?:stack|reporter)|prismjs-terminal|libtap|cardinal)[\\/]/, names: false },
    }[runner];
    // Asked with no runner, the reads are in place and change nothing until
    // one is named: a process that may yet run a suite.
    if (reader && !failureOutput.readers.includes(reader.prints.source)) {
        failureOutput.readers.push(reader.prints.source);
        failureOutput.prints = new RegExp(failureOutput.readers.join("|"));
        failureOutput.names || (failureOutput.names = reader.names);
        failureOutput.composes || (failureOutput.composes = reader.composes === true);
    }
    if (failureOutput.installed)
        return;
    failureOutput.installed = true;
    const rewritten = measuredFiles();
    const copies = (() => {
        const copy = resolve(__dirname, "../..") + sep;
        try {
            return [...new Set([copy, `${files.realpathSync(copy)}${sep}`])];
        }
        catch {
            return [copy];
        }
    })();
    // The copy lies in the project at .supercov/workspaces/workspace/<name>,
    // or at workspace-2 where it is one of several runs at once.
    const projects = copies
        .filter((copy) => /[\\/]\.supercov[\\/]workspaces[\\/]workspace(?:-\d+)?[\\/][^\\/]+[\\/]$/.test(copy))
        .map((copy) => resolve(copy, "../../../..") + sep);
    // The path inside the copy of a rewritten file that lies under one of `roots`.
    const rewrittenUnder = (roots, file) => {
        if (typeof file !== "string")
            return undefined;
        // ts-node names a file with forward slashes on Windows too.
        const named = sep === "\\" ? file.split("/").join(sep) : file;
        for (const root of roots) {
            if (named.startsWith(root)) {
                const local = named.slice(root.length).split(sep).join("/");
                return rewritten.has(local) ? local : undefined;
            }
        }
        return undefined;
    };
    const kept = (name, file) => resolve(__dirname, name, file);
    const calledByPrinter = (above) => {
        const holder = {};
        const limit = Error.stackTraceLimit;
        try {
            Error.stackTraceLimit = 1;
            Error.captureStackTrace(holder, above);
        }
        finally {
            Error.stackTraceLimit = limit;
        }
        return failureOutput.prints.test(String(holder.stack).split("\n")[1] ?? "");
    };
    const mapComment = "\n//# sourceMappingURL=data:application/json;base64,";
    const namedForItself = (file, contents) => {
        const text = typeof contents === "string" ? contents : contents.toString("utf8");
        const found = text.lastIndexOf(mapComment);
        if (found < 0)
            return contents;
        const encoded = text.slice(found + mapComment.length).trimEnd();
        if (/\s/.test(encoded))
            return contents;
        try {
            const map = JSON.parse(Buffer.from(encoded, "base64").toString("utf8"));
            map.sources = [basename(file)];
            const renamed = `${text.slice(0, found + mapComment.length)}${Buffer.from(JSON.stringify(map)).toString("base64")}\n`;
            return typeof contents === "string" ? renamed : Buffer.from(renamed, "utf8");
        }
        catch {
            return contents;
        }
    };
    // A transformer that compiles what it is given and reads no map in it
    // (ts-jest) leaves Jest a map from its output to the rewritten file, so a
    // frame read `src/crypto.ts:51:10` for line 10 of what the author wrote.
    // Such a map is taken through the rewritten file's own before Jest reads
    // it. One that already carries the author's text went through it in the
    // transformer, as Babel's and SWC's do.
    const digits = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const decoded = (mappings) => {
        const lines = [];
        const state = [0, 0, 0, 0, 0];
        for (const line of mappings.split(";")) {
            const segments = [];
            state[0] = 0;
            for (const text of line.split(",")) {
                if (text === "")
                    continue;
                const fields = [];
                let value = 0, shift = 0;
                for (const digit of text) {
                    const bits = digits.indexOf(digit);
                    value += (bits & 31) << shift;
                    if (bits & 32) {
                        shift += 5;
                        continue;
                    }
                    fields.push(value & 1 ? -(value >> 1) : value >> 1);
                    value = shift = 0;
                }
                segments.push(fields.map((field, index) => (state[index] += field)));
            }
            lines.push(segments);
        }
        return lines;
    };
    const encoded = (lines) => {
        const state = [0, 0, 0, 0, 0];
        const number = (value) => {
            let rest = value < 0 ? (-value << 1) | 1 : value << 1;
            let text = "";
            do {
                const bits = rest & 31;
                rest >>>= 5;
                text += digits[rest > 0 ? bits | 32 : bits];
            } while (rest > 0);
            return text;
        };
        return lines.map((segments) => {
            state[0] = 0;
            return segments.map((fields) => fields.map((field, index) => {
                const text = number(field - state[index]);
                state[index] = field;
                return text;
            }).join("")).join(",");
        }).join(";");
    };
    const ownMap = (file) => {
        const text = readSync(file, "utf8");
        const found = text.lastIndexOf(mapComment);
        return found < 0 ? undefined : JSON.parse(Buffer.from(text.slice(found + mapComment.length).trimEnd(), "base64").toString("utf8"));
    };
    const composed = (text) => {
        let map;
        try {
            map = JSON.parse(text);
            if (map?.version !== 3 || typeof map.mappings !== "string" || !Array.isArray(map.sources))
                return text;
            const through = map.sources.map((source, index) => {
                if (typeof source !== "string" || rewrittenUnder(copies, source) === undefined)
                    return undefined;
                const own = ownMap(source);
                if (!own || own.sourcesContent?.[0] === undefined || map.sourcesContent?.[index] === own.sourcesContent[0])
                    return undefined;
                return { own, lines: decoded(own.mappings) };
            });
            if (!through.some(Boolean))
                return text;
            const lines = decoded(map.mappings).map((segments) => segments.map((fields) => {
                const inner = fields.length >= 4 ? through[fields[1]] : undefined;
                if (!inner)
                    return fields;
                // The segment of the rewritten file's line that starts at or
                // before the position; one that maps nothing is Supercov's.
                const found = (inner.lines[fields[2]] ?? []).filter((segment) => segment[0] <= fields[3]).pop();
                if (!found || found.length < 4)
                    return [fields[0]];
                return [fields[0], fields[1], found[2], found[3], ...fields.slice(4)];
            }));
            through.forEach((inner, index) => {
                if (!inner)
                    return;
                const source = inner.own.sources?.[0];
                if (typeof source === "string" && isAbsolute(source))
                    map.sources[index] = source;
                map.sourcesContent ?? (map.sourcesContent = []);
                map.sourcesContent[index] = inner.own.sourcesContent[0];
            });
            map.mappings = encoded(lines);
            return JSON.stringify(map);
        }
        catch {
            return text;
        }
    };
    const { readFileSync: readSync, existsSync: exists } = fs;
    const { readFile: readPromise } = fs.promises;
    const { relative: relativePath } = path;
    function supercovReadFileSync(file, ...rest) {
        if (!failureOutput.prints)
            return Reflect.apply(readSync, this, [file, ...rest]);
        // A printer may name the file from where it runs.
        const local = rewrittenUnder(copies, typeof file === "string" && !isAbsolute(file) ? resolve(file) : file);
        if (local === undefined) {
            const contents = Reflect.apply(readSync, this, [file, ...rest]);
            return failureOutput.composes && typeof contents === "string" && typeof file === "string" && file.endsWith(".map")
                ? composed(contents)
                : contents;
        }
        if (calledByPrinter(supercovReadFileSync)) {
            const changed = kept(".changed", local);
            return Reflect.apply(readSync, this, [exists(changed) ? changed : kept(".authored", local), ...rest]);
        }
        const contents = Reflect.apply(readSync, this, [file, ...rest]);
        return failureOutput.names ? namedForItself(file, contents) : contents;
    }
    fs.readFileSync = supercovReadFileSync;
    // graceful-fs, which Jest reads through, copies `fs` when it loads, and a
    // tool that runs Jest in its own process has usually loaded it by then.
    for (const [file, cached] of Object.entries(Module._cache)) {
        if (/[\\/]graceful-fs[\\/]graceful-fs\.js$/.test(file) && typeof cached?.exports?.readFileSync === "function") {
            try {
                cached.exports.readFileSync = supercovReadFileSync;
            }
            catch { }
        }
    }
    fs.promises.readFile = async function supercovReadFile(file, ...rest) {
        const contents = await Reflect.apply(readPromise, this, [file, ...rest]);
        return failureOutput.names && rewrittenUnder(copies, file) !== undefined && (typeof contents === "string" || Buffer.isBuffer(contents))
            ? namedForItself(file, contents)
            : contents;
    };
    function supercovRelative(from, to) {
        if (!failureOutput.prints)
            return Reflect.apply(relativePath, this, [from, to]);
        const local = rewrittenUnder(copies, to) === undefined ? rewrittenUnder(projects, to) : undefined;
        return local !== undefined && calledByPrinter(supercovRelative)
            ? Reflect.apply(relativePath, this, [from, copies[0] + local.split("/").join(sep)])
            : Reflect.apply(relativePath, this, [from, to]);
    }
    path.relative = supercovRelative;
    Module.syncBuiltinESMExports();
    // ts-node compiles the text it is given, which is the rewritten file,
    // and its source map ends there: TypeScript reads no map in its input.
    // A frame under Mocha read `src/crypto.ts:37:10` for line 8, and a test
    // file's `:15:172` for column 12. ts-node keeps what it compiled in
    // memory and has source-map-support read it from there, so that is
    // where the map is carried on to the lines the author wrote: a handler
    // of Supercov's in the list the library keeps on the global object,
    // asked before its default.
    const shared = Symbol.for("source-map-support/sharedData");
    function supercovRetrieveSourceMap(source) {
        try {
            const file = typeof source === "string" && source.startsWith("file://") ? fileURLToPath(source) : source;
            if (rewrittenUnder(copies, file) === undefined)
                return null;
            let code;
            for (const read of globalThis[shared]?.retrieveFileHandlers ?? []) {
                code = read(file);
                if (code)
                    break;
            }
            const found = typeof code === "string" ? code.lastIndexOf("//# sourceMappingURL=data:application/json") : -1;
            if (found < 0)
                return null;
            const text = Buffer.from(code.slice(code.indexOf(",", found) + 1).trim(), "base64").toString("utf8");
            const through = composed(text);
            return through === text ? null : { url: source, map: through };
        }
        catch {
            return null;
        }
    }
    failureOutput.adopt = () => {
        const handlers = globalThis[shared]?.retrieveMapHandlers;
        if (Array.isArray(handlers) && !handlers.includes(supercovRetrieveSourceMap))
            handlers.unshift(supercovRetrieveSourceMap);
    };
    failureOutput.adopt();
}
/** source-map-support has loaded: it asks for the maps ts-node keeps. */
function adoptSourceMapSupport() {
    supercovFailureOutput();
    failureOutput.adopt();
}

module.exports = { adoptSourceMapSupport, supercovFailureOutput };

},
"./frameworks.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// Code added to some packages as a process loads them: Next.js, `send` (which
// Express serves files with) and Jest's runtime each take the copy for
// something it is not, or do again for every test file what a run needs once.
const Module = require("node:module");
const { resolve, sep } = require("node:path");
const { files } = require("./processStart.cjs");

// Next.js looks for lockfiles from its directory upwards, takes the outermost
// as its workspace root, and warns when it finds more than one. The copy
// holds the project's lockfile and lies inside the project, so every build
// under Supercov warned twice that the root "may not be correct", naming the
// copy's lockfile. The root Next picks is the project, which is right: it
// holds the copy and the dependencies. The copy's lockfile is taken out of
// the warning, which is not printed when no other is left; one the project
// really has twice still warns.
//
// The warning is recognised by its text where Next prints it, in whatever
// process loads Next: started by its own command, by a server of the
// project's, or from a script. Next 15.4 to 16.4 print it through `warnOnce`.
const copy = resolve(__dirname, "../..") + sep;
const copies = [...new Set([copy, (() => {
            try {
                return `${files.realpathSync(copy)}${sep}`;
            }
            catch {
                return copy;
            }
        })()])];
const quieted = `
;try { typeof warnOnce === "function" && (warnOnce = ((print) => function (...message) {
const text = message[0];
if (typeof text !== "string" || !text.includes("multiple lockfiles"))
    return print.apply(this, message);
const copies = ${JSON.stringify(copies)};
const lines = text.split("\\n");
const listed = (line) => /^\\s+\\* \\S/.test(line);
const kept = lines.filter((line) => !listed(line) || !copies.some((copy) => line.trim().slice(2).startsWith(copy)));
if (!kept.some(listed))
    return undefined;
return print.apply(this, [kept.join("\\n"), ...message.slice(1)]);
})(warnOnce)); } catch {}
`.replace(/\n\s*/g, " ");
// A strong pass's `next build` does not check types. The check emits
// nothing the server runs, and says nothing of a mutant: its worker reads
// the sources as their authors wrote them (authoredView.cjs), switches and
// all left out, so it checks the checkout the measured run built already. It
// took 12 s of a 30 s build, in every job of a pass split across jobs. A
// measured run still checks: whether its command passes is the project's.
const unchecked = process.env.SUPERCOV_STRONG === "1" ? `
;try { loadConfig = ((load) => async function loadConfig(...args) {
const config = await load.apply(this, args);
try {
    if (config && typeof config === "object") config.typescript = { ...(config.typescript || {}), ignoreBuildErrors: true };
} catch {}
return config;
})(loadConfig); } catch {}
`.replace(/\n\s*/g, " ") : "";
// A project's `turbopack.root`, set to its own directory, names the copy
// here, while the copy's dependencies are links into the project's
// node_modules. Turbopack resolves no package outside its root and
// panicked "Next.js package not found". The root Next settles on is
// widened to the nearest directory that holds the real `next` package
// too -- the project, which holds the copy; one that holds it is kept.
const widened = `
;try { loadConfig = ((load) => async function loadConfig(...args) {
const config = await load.apply(this, args);
try {
    const path = require("path"), fs = require("fs");
    const root = config && config.turbopack && config.turbopack.root;
    if (typeof root === "string") {
        const dir = path.resolve(args[1] || process.cwd());
        const held = [fs.realpathSync(path.dirname(require.resolve("next/package.json", { paths: [dir] })))];
        for (let at = dir; at.includes(path.sep + ".supercov" + path.sep); at = path.dirname(at)) {
            try { held.push(fs.realpathSync(path.join(at, "node_modules"))); } catch {}
        }
        let common = fs.realpathSync(root).split(path.sep);
        for (const target of held) {
            const parts = target.split(path.sep);
            let i = 0;
            while (i < common.length && i < parts.length && common[i] === parts[i]) i++;
            common = common.slice(0, i);
        }
        const widened = common.join(path.sep) || path.sep;
        if (widened !== fs.realpathSync(root)) {
            config.turbopack.root = widened;
            config.outputFileTracingRoot = widened;
        }
    }
} catch {}
return config;
})(loadConfig); } catch {}
`.replace(/\n\s*/g, " ");
const append = (content, code) => {
    // After the last statement, before the source map's line.
    const map = content.lastIndexOf("\n//# sourceMappingURL=");
    return map < 0 ? `${content}${code}` : `${content.slice(0, map)}${code}${content.slice(map)}`;
};
// Express's `res.sendFile` given a whole path refuses one with a name in it
// that starts with a dot: `send`, which serves it, takes any for a hidden file
// of the project's. The copy lies in `.supercov`, so every file sent this way
// was a 404. A path in the copy is judged as the project's own, which is
// refused still where the project itself holds, or lies in, such a directory.
// This is appended to `send` as it is compiled.
const sendAsProject = (() => {
    const checkout = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;
    const copyRoot = process.env.SUPERCOV_PROJECT_ROOT;
    if (!checkout || !copyRoot || checkout === copyRoot)
        return "";
    const names = (path) => path.replace(/[\\/]$/, "").split(sep);
    const copies = [copyRoot];
    try {
        copies.push(files.realpathSync(copyRoot));
    }
    catch {
        // As named.
    }
    return `
;try { containsDotFile = ((dotted) => function containsDotFile(parts) {
    const copies = ${JSON.stringify([...new Set(copies)].map(names))};
    const copy = copies.find((copy) => copy.every((name, at) => name === parts[at]));
    return dotted.call(this, copy ? [...${JSON.stringify(names(checkout))}, ...parts.slice(copy.length)] : parts);
})(containsDotFile); } catch {}
`.replace(/\n\s*/g, " ");
})();
const SEND = /[\\/]node_modules[\\/]send[\\/]index\.js$/;
// Jest gives every test file a source-map-support of its own, and
// `expect(...).toThrow` reads the error's stack: each test file that did
// parsed the map of each measured file in it again, a fifth of the time a
// measured run of Commander's suite took. A worker keeps what a map parses
// to, out of the test files' own environments: held there, one test file's
// would stay alive for the next. The parser is the library's own, and
// `_parseMappings` is where it leaves its result.
const KEPT_MAPPINGS = 2_000_000;
const keptMappings = new Map();
let keptLength = 0;
function parsedMappings(library, mappings, sourceRoot) {
    const key = `${sourceRoot ?? ""}\0${mappings}`;
    let parsed = keptMappings.get(key);
    if (parsed) {
        // The least recently read goes first.
        keptMappings.delete(key);
    }
    else {
        const { BasicSourceMapConsumer } = Module.createRequire(library)(library);
        parsed = Object.create(BasicSourceMapConsumer.prototype);
        parsed._parseMappings(mappings, sourceRoot);
        if (!Array.isArray(parsed.__generatedMappings) || !Array.isArray(parsed.__originalMappings))
            throw new TypeError("a source-map library that keeps its mappings elsewhere");
        keptLength += key.length;
    }
    keptMappings.set(key, parsed);
    for (const oldest of keptMappings.keys()) {
        if (keptLength <= KEPT_MAPPINGS || oldest === key)
            break;
        keptMappings.delete(oldest);
        keptLength -= oldest.length;
    }
    return parsed;
}
const SOURCE_MAP_CONSUMER = /[\\/]node_modules[\\/]source-map[\\/]lib[\\/]source-map-consumer\.js$/;
const keptParse = (library) => `
;try { BasicSourceMapConsumer.prototype._parseMappings = ((parse, kept) => function SourceMapConsumer_parseMappings(mappings, sourceRoot) {
    try {
        const parsed = kept(${JSON.stringify(library)}, mappings, sourceRoot);
        this.__generatedMappings = parsed.__generatedMappings;
        this.__originalMappings = parsed.__originalMappings;
    } catch {
        parse.call(this, mappings, sourceRoot);
    }
})(BasicSourceMapConsumer.prototype._parseMappings, require("vm").runInThisContext("process.__SUPERCOV_PARSED_MAPPINGS__")); } catch {}
`.replace(/\n\s*/g, " ");
// Jest loads a test's modules itself: what its runtime reads of a file it
// then compiles comes from `transformFile`, and from 30.4 from the `transform`
// of a cache each runtime holds, of a class of no name outside it: that one is
// met on the runtime's first module.
function jestModule(filename, options, code) {
    if (sendAsProject && SEND.test(filename))
        return `${code}\n${sendAsProject}`;
    // Jest's own, not one a test imports.
    if (options?.isInternalModule && SOURCE_MAP_CONSUMER.test(filename))
        return `${code}\n${keptParse(filename)}`;
    return code;
}
const jestRuntime = `
;try { ((runtime, read) => {
    const reads = (reader, name) => {
        const transform = reader[name];
        reader[name] = function (filename, options) {
            return read(filename, options, transform.call(this, filename, options));
        };
    };
    if (typeof runtime.transformFile === "function")
        return reads(runtime, "transformFile");
    const loads = ["requireInternalModule", "requireModule", "unstable_importModule"].map((name) => [name, runtime[name]]);
    for (const [name, load] of loads)
        runtime[name] = function (...args) {
            for (const [name, load] of loads)
                runtime[name] = load;
            if (this.transformCache)
                reads(Object.getPrototypeOf(this.transformCache), "transform");
            return load.apply(this, args);
        };
})((module.exports.default ?? module.exports).prototype, process.__SUPERCOV_JEST_MODULE__); } catch {}
`.replace(/\n\s*/g, " ");

// `next build` type-checks in a worker of its own instead of running tsc. A
// probe in a condition stops TypeScript narrowing through it, so an inferred
// return type widens, and a file outside the source roots that calls the
// function fails the build on code nobody wrote ("'client' is possibly
// 'null'"). Only that worker gets the authored view (authoredView.cjs): the
// bundler, and `next dev`, which sets TypeScript up in its main process, must
// read the copies.
const entrypoint = process.argv[1]?.replaceAll("\\", "/") ?? "";
let typeChecks = /\/node_modules\/next\/dist\/compiled\/jest-worker\/processChild\.js$/.test(entrypoint) ||
    // A worker thread, where Node marks this function (v8CoverageHook.cjs).
    (process.chdir.disabled === true && /\/node_modules\/(?:\.bin\/next$|next\/dist\/)/.test(entrypoint));

/** The text to compile for one of these packages' files. */
function appended(content, filename) {
    if (/[\\/]next[\\/]dist[\\/]lib[\\/]verify-typescript-setup\.js$/.test(filename)) {
        if (typeChecks) {
            typeChecks = false;
            require("./authoredView.cjs").installAuthoredSourceView();
        }
        return content;
    }
    if (/[\\/]next[\\/]dist[\\/]build[\\/]output[\\/]log\.js$/.test(filename))
        return append(content, quieted);
    if (/[\\/]next[\\/]dist[\\/]server[\\/]config\.js$/.test(filename))
        return append(content, `${widened}${unchecked}`);
    if (sendAsProject && SEND.test(filename))
        return `${content}\n${sendAsProject}`;
    if (/[\\/]jest-runtime[\\/]build[\\/]index\.js$/.test(filename)) {
        for (const [name, value] of [["__SUPERCOV_JEST_MODULE__", jestModule], ["__SUPERCOV_PARSED_MAPPINGS__", parsedMappings]])
            Object.defineProperty(process, name, { configurable: true, enumerable: false, writable: true, value });
        return `${content}\n${jestRuntime}`;
    }
    return content;
}

module.exports = { appended };

},
"./launchSupervisor.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// How the processes a command starts are measured too, on this computer or in
// a container or VM an SDK gives them. A process loads this when it starts
// one, or meets an SDK that builds one.
const { isAbsolute, posix, relative, resolve, sep } = require("node:path");
const { pathToFileURL } = require("node:url");
const { commandSummary, recordExecution: record, safeArgument } = require("./processStart.cjs");

const HOST_PATH_KEYS = ["hostPath", "source", "src", "localPath"];
const GUEST_PATH_KEYS = [
    "guestPath",
    "target",
    "destination",
    "containerPath",
];
const CACHE_IDENTITY = /^(?:warmup|snapshot|cache)(?:key|tag|id)$/i;
const patchedBuilders = new WeakSet();
const capabilityProxies = new WeakMap();
const importedCapabilityProxies = new WeakMap();
const importedMemberProxies = new WeakMap();
let remoteLaunchSequence = 0;

function isClassConstructor(value) {
    if (typeof value !== "function")
        return false;
    try {
        return /^class(?:\s|\{)/u.test(Function.prototype.toString.call(value));
    }
    catch {
        return false;
    }
}
function stringProperty(value, keys) {
    for (const key of keys) {
        const candidate = value[key];
        if (typeof candidate === "string" && candidate.length > 0)
            return candidate;
    }
    return undefined;
}
function containsPath(parent, child) {
    const local = relative(resolve(parent), resolve(child));
    if (local === "")
        return "";
    if (local.startsWith("..") || isAbsolute(local))
        return undefined;
    return local;
}
// A Windows host can mount its project into a Unix guest. Keep the
// mount's leading slash and translate only the host-relative suffix.
// A double slash can name a Windows network share.
function unixGuest(root) {
    return process.platform === "win32" && root.startsWith("/") && !root.startsWith("//");
}
function guestFileUrl(root, suffix = "") {
    if (unixGuest(root))
        return pathToFileURL(posix.resolve(root, suffix), { windows: false }).href;
    return pathToFileURL(resolve(root, suffix)).href;
}
/**
 * Find a host-to-guest mount that makes the isolated project visible to a
 * remote executor. This deliberately recognizes data shape, not a provider or
 * package name.
 */
function discoverWorkspaceMapping(value, hostRoot, depth = 0) {
    if (!value || typeof value !== "object" || depth > 5)
        return undefined;
    if (Array.isArray(value)) {
        for (const item of value.slice(0, 200)) {
            const mapping = discoverWorkspaceMapping(item, hostRoot, depth + 1);
            if (mapping)
                return mapping;
        }
        return undefined;
    }
    const candidate = value;
    const hostPath = stringProperty(candidate, HOST_PATH_KEYS);
    const guestPath = stringProperty(candidate, GUEST_PATH_KEYS);
    if (hostPath && guestPath) {
        const local = containsPath(hostPath, hostRoot);
        if (local !== undefined) {
            return {
                hostRoot: resolve(hostRoot),
                guestRoot: unixGuest(guestPath)
                    ? posix.resolve(guestPath, local.split(sep).join("/"))
                    : resolve(guestPath, local),
            };
        }
    }
    for (const nested of Object.values(candidate).slice(0, 200)) {
        const mapping = discoverWorkspaceMapping(nested, hostRoot, depth + 1);
        if (mapping)
            return mapping;
    }
    return undefined;
}
function scopeCacheValue(value, fingerprint) {
    const suffix = `supercov-${fingerprint.slice(0, 20)}`;
    return value.includes(suffix) ? value : `${value}-${suffix}`;
}
/** Clone only branches that contain a recognized cache/snapshot identity. */
function scopeCapabilityCache(value, fingerprint, depth = 0) {
    if (!value || typeof value !== "object" || depth > 5)
        return { value, changed: [] };
    if (Array.isArray(value)) {
        const changed = [];
        let cloned;
        for (let index = 0; index < value.length; index += 1) {
            const nested = scopeCapabilityCache(value[index], fingerprint, depth + 1);
            if (nested.changed.length > 0) {
                cloned ??= [...value];
                cloned[index] = nested.value;
                changed.push(...nested.changed.map((path) => `[${index}]${path}`));
            }
        }
        return { value: cloned ?? value, changed };
    }
    const source = value;
    let clone;
    const changed = [];
    for (const key of Reflect.ownKeys(source)) {
        if (typeof key !== "string")
            continue;
        const nestedValue = source[key];
        if (CACHE_IDENTITY.test(key) && typeof nestedValue === "string") {
            clone ??= { ...source };
            clone[key] = scopeCacheValue(nestedValue, fingerprint);
            changed.push(key);
            continue;
        }
        const nested = scopeCapabilityCache(nestedValue, fingerprint, depth + 1);
        if (nested.changed.length > 0) {
            clone ??= { ...source };
            clone[key] = nested.value;
            changed.push(...nested.changed.map((path) => `${key}.${path}`));
        }
    }
    return { value: clone ?? value, changed };
}
function replaceRoot(value, mapping) {
    const hostRoot = mapping.hostRoot.replaceAll("\\", "/").replace(/\/$/, "");
    const guestRoot = mapping.guestRoot.replaceAll("\\", "/").replace(/\/$/, "");
    const normalized = value.replaceAll("\\", "/");
    const hostUrl = pathToFileURL(mapping.hostRoot).href.replace(/\/$/, "");
    const guestUrl = guestFileUrl(mapping.guestRoot).replace(/\/$/, "");
    if (normalized === hostRoot)
        return guestRoot;
    if (normalized.startsWith(`${hostRoot}/`))
        return `${guestRoot}/${normalized.slice(hostRoot.length + 1)}`;
    if (value === hostUrl)
        return guestUrl;
    if (value.startsWith(`${hostUrl}/`))
        return `${guestUrl}/${value.slice(hostUrl.length + 1)}`;
    return value;
}
function appendNodeImport(existing, registerUrl) {
    const addition = `--import=${registerUrl}`;
    if (existing?.includes(addition))
        return existing;
    return [existing, addition].filter(Boolean).join(" ");
}
// `process.env` asks the system for each value and whether each name is there:
// of the many a process has, only Supercov's are asked for.
function coverageVariables(environment) {
    const own = {};
    for (const key of Reflect.ownKeys(environment)) {
        const value = typeof key === "string" && key.startsWith("SUPERCOV_") ? environment[key] : undefined;
        if (value !== undefined)
            own[key] = value;
    }
    return own;
}
/** Build an environment whose paths remain valid inside the discovered VM. */
function guestCoverageEnvironment(mapping, coverageEnvironment = process.env, existingEnvironment = {}) {
    const translated = Object.fromEntries(Object.entries(coverageVariables(coverageEnvironment)).map(([key, value]) => [
        key,
        value === undefined ? value : replaceRoot(value, mapping),
    ]));
    const registerUrl = guestFileUrl(mapping.guestRoot, ".supercov/node_modules/register.mjs");
    return {
        ...existingEnvironment,
        ...translated,
        SUPERCOV_PROJECT_ROOT: mapping.guestRoot,
        SUPERCOV_CJS_INTERCEPT: "1",
        SUPERCOV_DURABLE_EVIDENCE_EACH_TEST: "1",
        NODE_OPTIONS: appendNodeImport(existingEnvironment.NODE_OPTIONS, registerUrl),
    };
}
function launchOptions(value) {
    if (!value || typeof value !== "object" || Array.isArray(value))
        return false;
    const candidate = value;
    return ((Array.isArray(candidate.argv) &&
        candidate.argv.every((item) => typeof item === "string")) ||
        (Array.isArray(candidate.cmd) &&
            candidate.cmd.every((item) => typeof item === "string")) ||
        typeof candidate.command === "string");
}
function launchArgv(value) {
    if (Array.isArray(value.argv))
        return value.argv;
    if (Array.isArray(value.cmd))
        return value.cmd;
    return [String(value.command)];
}
// A plain map of environment variables, as `run(argv, { ...process.env })`
// passes one: string values under variable names, at least one of them in
// capitals, and nothing an options object would carry. A name is anything
// without `=`: Windows' own environment has `ProgramFiles(x86)`, and a map
// copied from it was taken for options and its guest left unconfigured.
function environmentMap(value) {
    const entries = Object.entries(value);
    return (entries.length > 0 &&
        entries.every(([name, item]) => typeof item === "string" && /^[^=\0]+$/.test(name)) &&
        entries.some(([name]) => /^[A-Z_][A-Z0-9_]*$/.test(name)) &&
        !launchOptions(value));
}
function injectRemoteLaunch(options, mapping) {
    const coverage = {
        ...process.env,
        SUPERCOV_EXECUTION_LOG_SHARD: `${process.pid}-${++remoteLaunchSequence}`,
    };
    if (environmentMap(options))
        return guestCoverageEnvironment(mapping, coverage, options);
    // The SDK's own name for a command's environment: `env`, `environment`
    // or, as E2B spells it, `envs`. A new one is called `env`.
    const environmentKey = ["env", "environment", "envs"].find((key) => key in options) ?? "env";
    const existing = options[environmentKey];
    return {
        ...options,
        [environmentKey]: guestCoverageEnvironment(mapping, coverage, existing && typeof existing === "object"
            ? existing
            : {}),
    };
}
function wrapResult(value, mapping) {
    if (value instanceof Promise)
        return value.then((result) => wrapCapabilityObject(result, mapping));
    return wrapCapabilityObject(value, mapping);
}

// A Proxy `get` trap must return the exact value of a non-configurable,
// non-writable own data property (and `undefined` for a non-configurable
// accessor without a getter). Constructors commonly expose `prototype` this
// way. Returning another capability proxy is a TypeError before user code can
// run, as seen with PrismaSessionStorage during a VM bake.
function fixedProxyValue(target, property) {
    const descriptor = Reflect.getOwnPropertyDescriptor(target, property);
    if (!descriptor || descriptor.configurable)
        return { fixed: false };
    if ("value" in descriptor && !descriptor.writable)
        return { fixed: true, value: descriptor.value };
    if (!("value" in descriptor) && descriptor.get === undefined)
        return { fixed: true, value: undefined };
    return { fixed: false };
}

function wrapImportedMember(member, receiver, invoke) {
    let members = importedMemberProxies.get(receiver);
    if (!members) {
        members = new WeakMap();
        importedMemberProxies.set(receiver, members);
    }
    const cached = members.get(member);
    if (cached)
        return cached;
    const proxy = new Proxy(member, {
        apply(target, _thisArgument, args) {
            return invoke(target, receiver, args);
        },
        construct(target, args, newTarget) {
            return wrapImportedCapability(Reflect.construct(target, args, newTarget));
        },
    });
    members.set(member, proxy);
    return proxy;
}
/**
 * A remote SDK can hide its first executable launch inside a configuration
 * callback (for example an image warmup hook). Decorate callbacks in ordinary
 * configuration data so capability objects delivered later receive the same
 * provider-neutral launch supervision as objects returned directly by the SDK.
 * Accessors and class instances are deliberately left alone.
 */
function wrapCapabilityCallbacks(value, mapping, depth = 0, seen = new WeakMap()) {
    if (typeof value === "function") {
        // A class is a nominal value as well as a callable capability. Replacing
        // it with a Proxy changes strict constructor identity in registries such
        // as Lexical, ORMs and dependency-injection containers. Static builder
        // methods are supervised at the export boundary; classes passed through
        // ordinary configuration must remain the exact original value.
        if (isClassConstructor(value))
            return value;
        const cached = seen.get(value);
        if (cached)
            return cached;
        const original = value;
        const wrapped = function supercovCapabilityCallback(...args) {
            return wrapResult(Reflect.apply(original, this, args.map((argument) => wrapCapabilityObject(argument, mapping))), mapping);
        };
        seen.set(value, wrapped);
        return wrapped;
    }
    if (!value || typeof value !== "object" || depth > 5)
        return value;
    const cached = seen.get(value);
    if (cached)
        return cached;
    const prototype = Object.getPrototypeOf(value);
    if (!Array.isArray(value) && prototype !== Object.prototype && prototype !== null)
        return value;
    const clone = Array.isArray(value)
        ? [...value]
        : Object.create(prototype);
    seen.set(value, clone);
    let changed = false;
    for (const key of Reflect.ownKeys(value).slice(0, 200)) {
        const descriptor = Object.getOwnPropertyDescriptor(value, key);
        if (!descriptor || !("value" in descriptor))
            continue;
        const wrapped = wrapCapabilityCallbacks(descriptor.value, mapping, depth + 1, seen);
        if (wrapped !== descriptor.value)
            changed = true;
        Object.defineProperty(clone, key, { ...descriptor, value: wrapped });
    }
    if (!changed) {
        seen.set(value, value);
        return value;
    }
    return clone;
}
/**
 * Follow an opaque image/pool/machine-style object graph. Any method accepting
 * an argv-shaped options object receives the translated Supercov environment.
 */
function wrapCapabilityObject(value, mapping) {
    if ((!value || typeof value !== "object") && typeof value !== "function")
        return value;
    if (isClassConstructor(value)) {
        patchBuilder(value);
        return value;
    }
    const object = value;
    const cached = capabilityProxies.get(object);
    if (cached)
        return cached;
    const proxy = new Proxy(object, {
        get(target, property) {
            const fixed = fixedProxyValue(target, property);
            if (fixed.fixed)
                return fixed.value;
            // Use the real target as the receiver so SDK getters backed by private
            // fields keep their brand check. Method calls are likewise bound below.
            const member = Reflect.get(target, property, target);
            if (typeof member !== "function")
                return member;
            return (...args) => {
                let callArguments = args;
                let index = args.findIndex(launchOptions);
                let positionalCommand;
                if (index < 0 &&
                    typeof property === "string" &&
                    /^(?:exec|execute|launch|run|spawn)$/i.test(property)) {
                    const commandIndex = args.findIndex((argument) => typeof argument === "string" ||
                        (Array.isArray(argument) && argument.every((item) => typeof item === "string")));
                    if (commandIndex >= 0) {
                        const command = args[commandIndex];
                        positionalCommand = Array.isArray(command)
                            ? command
                            : [String(command), ...(Array.isArray(args[commandIndex + 1]) ? args[commandIndex + 1] : [])];
                        index = args.findIndex((argument, argumentIndex) => argumentIndex > commandIndex &&
                            Boolean(argument) &&
                            typeof argument === "object" &&
                            !Array.isArray(argument));
                    }
                }
                if (index >= 0) {
                    const original = args[index];
                    callArguments = [...args];
                    callArguments[index] = injectRemoteLaunch(original, mapping);
                    record({
                        event: "remote-launch",
                        command: commandSummary(positionalCommand ?? launchArgv(original)),
                        guestRoot: mapping.guestRoot,
                    });
                }
                else if (typeof property === "string" &&
                    /env/i.test(property) &&
                    args.length === 1 &&
                    args[0] &&
                    typeof args[0] === "object" &&
                    environmentMap(args[0])) {
                    // A builder that takes the command's environment by itself
                    // (`withEnvironment(env)`) before it starts the command.
                    callArguments = [injectRemoteLaunch(args[0], mapping)];
                    record({
                        event: "remote-launch",
                        command: commandSummary([property]),
                        guestRoot: mapping.guestRoot,
                    });
                }
                return wrapResult(Reflect.apply(member, target, callArguments), mapping);
            };
        },
    });
    capabilityProxies.set(object, proxy);
    return proxy;
}
/**
 * Proxy a value imported by a first-party ESM launcher. The proxy remains
 * provider-neutral: it waits until arguments reveal a host/guest mount, then
 * delegates to the same capability graph used for CommonJS exports.
 */
function wrapImportedCapability(value) {
    if ((!value || typeof value !== "object") && typeof value !== "function")
        return value;
    if (isClassConstructor(value)) {
        patchBuilder(value);
        patchMountMethods(value);
        return value;
    }
    const object = value;
    const cached = importedCapabilityProxies.get(object);
    if (cached)
        return cached;
    const invoke = (callable, receiver, args) => {
        const hostRoot = process.env["SUPERCOV_PROJECT_ROOT"];
        const mapping = hostRoot
            ? args.map((argument) => discoverWorkspaceMapping(argument, hostRoot)).find(Boolean)
            : undefined;
        if (mapping) {
            const fingerprint = process.env["SUPERCOV_EXECUTION_FINGERPRINT"] ?? "unversioned";
            const scopedArguments = args.map((argument) => scopeCapabilityCache(argument, fingerprint));
            const supervisedArguments = scopedArguments.map((entry) => wrapCapabilityCallbacks(entry.value, mapping));
            record({
                event: "workspace-capability",
                hostRoot: mapping.hostRoot,
                guestRoot: mapping.guestRoot,
                cacheIdentities: scopedArguments.flatMap((entry) => entry.changed),
            });
            return wrapResult(Reflect.apply(callable, receiver, supervisedArguments), mapping);
        }
        return wrapImportedCapability(Reflect.apply(callable, receiver, args));
    };
    const proxy = new Proxy(object, {
        get(target, property) {
            const fixed = fixedProxyValue(target, property);
            if (fixed.fixed)
                return fixed.value;
            const member = Reflect.get(target, property, target);
            if (isClassConstructor(member)) {
                patchBuilder(member);
                return member;
            }
            if (typeof member !== "function")
                return wrapImportedCapability(member);
            return wrapImportedMember(member, target, invoke);
        },
        ...(typeof value === "function"
            ? {
                apply(target, thisArgument, args) {
                    return invoke(target, thisArgument, args);
                },
                construct(target, args, newTarget) {
                    const result = Reflect.construct(target, args, newTarget);
                    return wrapImportedCapability(result);
                },
            }
            : {}),
    });
    importedCapabilityProxies.set(object, proxy);
    return proxy;
}
const patchedMountMethods = new WeakSet();
/**
 * A builder made with `new` (`new GenericContainer(image)`) takes its mounts
 * on an instance method, `withBindMounts([{ source, target }])`. The class
 * itself must stay the exact value it is -- registries compare constructors
 * -- so its mount methods are patched in place instead: called with a mount
 * of the workspace, the builder they return is followed, and its later calls
 * (`withEnvironment`, `start`) see the mapping. Called without one, they do
 * what they always did.
 */
function patchMountMethods(builder) {
    for (let prototype = builder.prototype; prototype && prototype !== Object.prototype; prototype = Object.getPrototypeOf(prototype)) {
        for (const name of Object.getOwnPropertyNames(prototype)) {
            if (!/mount/i.test(name))
                continue;
            const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
            if (!descriptor ||
                typeof descriptor.value !== "function" ||
                !descriptor.writable ||
                patchedMountMethods.has(descriptor.value))
                continue;
            const original = descriptor.value;
            const patched = function supercovMountMethod(...args) {
                const hostRoot = process.env["SUPERCOV_PROJECT_ROOT"];
                const mapping = hostRoot
                    ? args.map((argument) => discoverWorkspaceMapping(argument, hostRoot)).find(Boolean)
                    : undefined;
                const result = Reflect.apply(original, this, args);
                if (!mapping)
                    return result;
                record({
                    event: "workspace-capability",
                    hostRoot: mapping.hostRoot,
                    guestRoot: mapping.guestRoot,
                    cacheIdentities: [],
                });
                return wrapResult(result, mapping);
            };
            patchedMountMethods.add(patched);
            Object.defineProperty(prototype, name, { ...descriptor, value: patched });
        }
    }
}
function patchBuilder(builder) {
    if (patchedBuilders.has(builder))
        return;
    const descriptor = Object.getOwnPropertyDescriptor(builder, "build");
    if (!descriptor || typeof descriptor.value !== "function" || !descriptor.writable)
        return;
    const original = descriptor.value;
    Object.defineProperty(builder, "build", {
        ...descriptor,
        value: function supercovCapabilityBuild(...args) {
            const hostRoot = process.env["SUPERCOV_PROJECT_ROOT"];
            const mapping = hostRoot
                ? discoverWorkspaceMapping(args[0], hostRoot)
                : undefined;
            if (!mapping)
                return Reflect.apply(original, this, args);
            const fingerprint = process.env["SUPERCOV_EXECUTION_FINGERPRINT"] ?? "unversioned";
            const scoped = scopeCapabilityCache(args[0], fingerprint);
            const callArguments = [
                wrapCapabilityCallbacks(scoped.value, mapping),
                ...args.slice(1),
            ];
            record({
                event: "workspace-capability",
                hostRoot: mapping.hostRoot,
                guestRoot: mapping.guestRoot,
                cacheIdentities: scoped.changed,
            });
            return wrapResult(Reflect.apply(original, this, callArguments), mapping);
        },
    });
    patchedBuilders.add(builder);
}
// spawn, fork and execFile take (file, args?, options?, callback?): options
// follow an argument list, or an explicit null or undefined in its place. exec
// takes (command, options?, callback?), and calls execFile as (file, options,
// callback) itself -- that object is the options, not an argument list.
function childOptionsIndex(method, args) {
    if (method === "spawn" ||
        method === "spawnSync" ||
        method === "fork" ||
        method === "execFile" ||
        method === "execFileSync")
        return Array.isArray(args[1]) || (args[1] == null && args.length > 2) ? 2 : 1;
    if (method === "exec" || method === "execSync")
        return 1;
    return undefined;
}
/**
 * util.promisify(exec) and util.promisify(execFile) resolve { stdout, stderr }
 * through a function Node keeps on the original, and that function calls the
 * original. A wrapper carries its own, which calls the wrapper, or a promisified
 * call resolves the bare stdout string and skips the wrapper.
 */
function promisified(wrapper, args) {
    let settle;
    let reject;
    const promise = new Promise((ok, fail) => {
        settle = ok;
        reject = fail;
    });
    promise.child = wrapper(...args, (error, stdout, stderr) => {
        if (error !== null) {
            error.stdout = stdout;
            error.stderr = stderr;
            reject(error);
        }
        else
            settle({ stdout, stderr });
    });
    return promise;
}
function injectChildEnvironment(method, args) {
    const index = childOptionsIndex(method, args);
    if (index === undefined)
        return args;
    const next = [...args];
    const original = next[index];
    const options = original && typeof original === "object" && !Array.isArray(original)
        ? original
        : {};
    const inherited = coverageVariables(process.env);
    const existingEnvironment = options.env && typeof options.env === "object"
        ? options.env
        : undefined;
    if (existingEnvironment?.["SUPERCOV_INTERNAL_ENGINE"] === "1" ||
        existingEnvironment?.["SUPERCOV_INTERNAL_INSTRUMENTER"] === "1")
        return args;
    const environment = existingEnvironment
        ? { ...existingEnvironment, ...inherited }
        : { ...process.env, ...inherited };
    // The runtime child wrapper has captured the current async test scope in
    // these options. An inherited setup/unscoped carrier from the launcher
    // must not overwrite it when we restore the other coverage variables.
    if (existingEnvironment?.SUPERCOV_CONTEXT !== undefined)
        environment.SUPERCOV_CONTEXT = existingEnvironment.SUPERCOV_CONTEXT;
    // The register path must come from THIS module's own location, never from
    // the environment or the working directory. Monorepo runners both defeat
    // the old derivation at once: turbo's strict env strips SUPERCOV_PROJECT_ROOT
    // from task children, and it runs each task with cwd inside the package --
    // so the fallback fabricated packages/<name>/.supercov/register.mjs and
    // every task aborted with ERR_MODULE_NOT_FOUND. launchSupervisor.cjs is
    // generated into the same .supercov directory as register.mjs.
    environment.NODE_OPTIONS = appendNodeImport(existingEnvironment?.NODE_OPTIONS ?? process.env.NODE_OPTIONS, pathToFileURL(resolve(__dirname, "register.mjs")).href);
    // The Playwright runner marked its children as not test workers; a process
    // it forks from its worker entry is one (see register.mjs).
    if (method === "fork" &&
        environment.SUPERCOV_PLAYWRIGHT_WORKER !== undefined &&
        /\/worker\/(?:workerProcessEntry|workerMain)\.js$/.test(String(args[0]).replaceAll("\\", "/")))
        environment.SUPERCOV_PLAYWRIGHT_WORKER = "1";
    next[index] = { ...options, env: environment };
    if (typeof original === "function")
        next.splice(index + 1, 0, original);
    record({
        event: "child-launch",
        method,
        command: safeArgument(String(args[0] ?? "")),
    });
    return next;
}
// A signal a crash raises, never the SIGTERM or SIGKILL a suite's teardown
// sends. A child it ends says nothing: on 2026-11-06 a backend that died so
// right after it listened read as one that never became ready, and a
// Playwright worker as one that "exited unexpectedly".
const CRASH_SIGNALS = new Set(["SIGSEGV", "SIGBUS", "SIGILL", "SIGFPE", "SIGABRT", "SIGTRAP", "SIGSYS"]);
// The command a child ran, its arguments too: `spawn("npm", ["run",
// "build"])` names its build only with them.
function commandLine(args) {
    const words = Array.isArray(args[1]) ? args[1] : [];
    return [args[0], ...words].map((word) => String(word ?? "")).join(" ");
}
// A child that a crash signal ended, or that exited non-zero: a build the
// command started from its own code, which the command's words do not
// name, is told apart from one it never ran by this.
function noteExit(signal, code, child, args, started) {
    const crashed = CRASH_SIGNALS.has(signal);
    if (!crashed && !(signal == null && typeof code === "number" && code !== 0))
        return;
    record({
        event: "child-exit",
        ...(typeof child === "number" ? { child } : {}),
        ...(crashed ? { signal } : { code }),
        command: safeArgument(commandLine(args)),
        ranMs: Date.now() - started,
    });
}
// The directory a child's V8 writes its coverage to, if it does.
function childCoverageDirectory(method, args) {
    const index = childOptionsIndex(method, args);
    const options = index === undefined ? undefined : args[index];
    const environment = options && typeof options === "object" && !Array.isArray(options) && options.env && typeof options.env === "object"
        ? options.env
        : process.env;
    const directory = environment.NODE_V8_COVERAGE;
    const cwd = options && typeof options === "object" && typeof options.cwd === "string" ? options.cwd : process.cwd();
    return directory ? resolve(cwd, directory) : undefined;
}
function watchChild(method, args, run) {
    const started = Date.now();
    let launched;
    try {
        launched = run();
    }
    catch (error) {
        // execSync and execFileSync throw for a child that failed.
        noteExit(error?.signal, error?.status, error?.pid, args, started);
        throw error;
    }
    // A child that wrote V8's coverage has its files read through the copies
    // before the command that started it reads them. A child started
    // asynchronously is read when it exits (`ChildProcess.prototype.spawn`).
    if (method === "spawnSync" || method === "execSync" || method === "execFileSync") {
        if (method === "spawnSync")
            noteExit(launched?.signal, launched?.status, launched?.pid, args, started);
        const coverage = childCoverageDirectory(method, args);
        // The reader loads only where a child wrote V8's coverage.
        if (coverage)
            require("./v8Coverage.cjs").rewriteV8Coverage(coverage);
    }
    else if (typeof launched?.once === "function")
        launched.once("exit", (code, signal) => noteExit(signal, code, launched.pid, args, started));
    return launched;
}
/** One of `child_process`'s functions, called by the program: `original`, with this run's settings for the child. */
function superviseLaunch(childProcess, method, original, args) {
    return watchChild(method, args, () => Reflect.apply(original, childProcess, injectChildEnvironment(method, args)));
}

module.exports = {
    discoverWorkspaceMapping,
    guestCoverageEnvironment,
    patchBuilder,
    promisified,
    scopeCapabilityCache,
    superviseLaunch,
    wrapCapabilityObject,
    wrapImportedCapability,
};

},
"./moduleHooks.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// Where an `import` leads in a measured process, and what a `require` that
// found nothing was looking for. register.mjs registers these hooks in the
// thread that loads modules where Node can, and in one of their own where it
// cannot (resolve-loader.mjs).
const Module = require("node:module");
const fs = require("node:fs");
const { dirname, resolve: resolvePath, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const util = require("node:util");
const { askBuiltin, builtin, files, heldFile, isMeasured, maps, onBuiltin, part } = require("./processStart.cjs");
const { registerHooks } = Module;
const { appendFileSync, existsSync, mkdirSync, readFileSync, realpathSync, renameSync, writeFileSync } = files;
// Whether this thread can have a `load` hook. Before 22.22.3, 24.11.1 and
// 25.1, Node runs a CommonJS file that is imported while there is one with a
// `require` of its own making, which has no `require.cache` and goes past
// `Module._load`. Any `--import` makes Node import the program too, so every
// CommonJS test file failed at its `require("node:test")` there. Such a Node
// has the resolve hook alone.
const [major, minor, patch] = process.versions.node.split(".").map(Number);
const version = major * 1e4 + minor * 1e2 + patch;
const LOAD_HOOK = typeof registerHooks === "function" &&
    (version >= 250100 || (major === 24 && version >= 241101) || (major === 22 && version >= 222203));
// Supercov's own files, as an ES module names them.
const OWN_FILES = pathToFileURL(__dirname + sep).href;
const RUNTIME = `${OWN_FILES}runtime.mjs`;
const TARGET = process.env.SUPERCOV_PLAYWRIGHT_MODULE ?? "@playwright/test";
const REPLACEMENT = process.env.SUPERCOV_PLAYWRIGHT_WRAPPER ??
    "./.supercov/node_modules/playwright.mjs";
const PROJECT_ROOT = process.env.SUPERCOV_PROJECT_ROOT;
const ORIGINAL_CONFIG = process.env.SUPERCOV_ORIGINAL_PLAYWRIGHT_CONFIG;
function belongsToProject(parentURL) {
    if (!parentURL || parentURL.includes("/node_modules/"))
        return false;
    // Never redirect the original config while Playwright is synchronously
    // loading it. Test modules still need the ESM redirect because Playwright's
    // transform path does not consistently pass through Module._load.
    if (ORIGINAL_CONFIG &&
        parentURL === pathToFileURL(resolvePath(ORIGINAL_CONFIG)).href)
        return false;
    if (!PROJECT_ROOT)
        return parentURL.includes("/tests/");
    // Derive the URL the way Node derives parentURL, or the two never match on
    // Windows: a hand-built `file://C:/...` is not the `file:///C:/...` that
    // pathToFileURL produces, and every project module would read as foreign.
    const projectURL = pathToFileURL(PROJECT_ROOT).href.replace(/\/?$/, "/");
    const generatedURL = `${projectURL}.supercov/`;
    return (parentURL.startsWith(projectURL) && !parentURL.startsWith(generatedURL));
}
// Supercov's own files, `nodeTest.mjs` among them, which takes the runner's
// API as it is. Any other module gets the adapter for `node:test`, a
// dependency's too: a library can register its users' tests (a property
// testing one: `propTest("sorts", ...)`), and a test the adapter never saw is
// one the run does not have.
function registersTests(parentURL) {
    return Boolean(parentURL) && !parentURL.startsWith("node:") && !parentURL.startsWith(OWN_FILES) &&
        !parentURL.includes("/.supercov/node_modules/");
}
// A dependency that registers Playwright tests, or builds a `test` of its own
// for specs to use, gets the wrapper as a spec does. Playwright's own packages
// do not, nor, where the wrapper wraps a package's fixtures, that package.
function registersPlaywrightTests(parentURL) {
    return TARGET === "@playwright/test" && registersTests(parentURL) &&
        parentURL.includes("/node_modules/") &&
        !/\/node_modules\/(?:@playwright\/[^/]+|playwright|playwright-core)\//.test(parentURL);
}
let typescriptRequireHook = false;
// Where this process notes the project modules it loads (`register.mjs`
// names it): a mock server a suite starts is reached by the tests it serves,
// and a change to a file it loaded is a change for them alone.
let supportFile;
const supportModules = new Set();
// A project file, not a dependency nor Supercov's own: the copy itself lives
// under `.supercov/`, so the project root decides.
function projectFile(file) {
    if (!PROJECT_ROOT || !file.startsWith(PROJECT_ROOT))
        return false;
    const local = file.slice(PROJECT_ROOT.replace(/[\\/]$/, "").length);
    return /^[\\/]./.test(local) && !/^[\\/]\.supercov[\\/]/.test(local) && !/[\\/]node_modules[\\/]/.test(local);
}
function noteLoaded(url) {
    if (!supportFile || !url.startsWith("file:") || supportModules.has(url))
        return;
    supportModules.add(url);
    try {
        if (!projectFile(fileURLToPath(url)))
            return;
    }
    catch {
        return;
    }
    try {
        appendFileSync(supportFile, `${JSON.stringify({ loaded: url })}\n`);
    }
    catch {
        // Not recorded: the file counts for every test, as before.
    }
}
// Where this process notes a file a test asked for by its path and Node did
// not find, in the copy: the copy leaves out build output, and a test that
// loads `../dist/x.js` an earlier build made fails as a missing module.
// Noted where SUPERCOV_MISSING_LOADS names, so the run can say which file
// the copy lacks and why.
let missingFile;
function noteMissing(file) {
    if (missingFile && projectFile(file))
        appendFileSync(missingFile, `${JSON.stringify({ missing: file })}\n`);
}
function noteMissingImport(specifier, parentURL, error) {
    try {
        // A package imported by its own name (`import "pkg"` in pkg) whose
        // `exports` lead to a file the copy left out: the specifier names no
        // path, the error names the file.
        const url = /^(?:\.{1,2}\/|\/|file:)/.test(specifier)
            ? new URL(specifier, parentURL ?? pathToFileURL(`${process.cwd()}/`))
            : typeof error?.url === "string" && error.url.startsWith("file:")
                ? new URL(error.url)
                : undefined;
        if (url)
            noteMissing(fileURLToPath(url));
    }
    catch {
        // Not noted: the run says nothing of it, as before.
    }
}
// The checkout the copy was made from. A test can reach it by its own path
// rather than the copy's: through a link in node_modules to the package
// (`npm link`, a workspace), or a path the environment names. What it then
// loads is the project's own build, made from source that was never
// instrumented: it ran, and no source of the run was credited. The same
// file in the copy is the one the run measures, so the load is the copy's;
// a file the copy does not have (its build was not made there) is noted, so
// the run can say what ran outside it.
const CHECKOUT = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;
const checkoutRoots = (() => {
    if (!CHECKOUT || !PROJECT_ROOT || CHECKOUT === PROJECT_ROOT)
        return [];
    const roots = [CHECKOUT];
    try {
        const real = realpathSync(CHECKOUT);
        if (real !== CHECKOUT)
            roots.push(real);
    }
    catch {
        // As named.
    }
    return roots.map((root) => root.replace(/[\\/]$/, "") + sep);
})();
// The file in the copy for a file of the checkout outside it, or undefined
// for any other file. Dependencies and Supercov's own directory (the copy
// lies in it) are never the copy's: every dependency's real path is in the
// checkout too, and is told apart by its first few characters, before
// anything else is done with it.
const NESTED = `${sep}node_modules${sep}`;
function inCopy(file) {
    const root = checkoutRoots.find((root) => file.startsWith(root));
    if (!root ||
        file.startsWith(`node_modules${sep}`, root.length) ||
        file.startsWith(`.supercov${sep}`, root.length) ||
        file.includes(NESTED, root.length))
        return undefined;
    const copied = resolvePath(PROJECT_ROOT, file.slice(root.length));
    if (existsSync(copied))
        return copied;
    if (missingFile) {
        try {
            appendFileSync(missingFile, `${JSON.stringify({ outside: file })}\n`);
        }
        catch {
            // Not noted: the run says nothing of it, as before.
        }
    }
    return undefined;
}
// The checkout's roots as URLs: a resolved module's URL is compared as it
// is, and only one in the checkout is made a path.
const checkoutURLs = checkoutRoots.map((root) => pathToFileURL(root).href.replace(/\/?$/, "/"));
function intoCopy(resolved) {
    const url = resolved?.url;
    if (typeof url !== "string")
        return resolved;
    const root = checkoutURLs.find((root) => url.startsWith(root));
    // Every dependency's real path is in the checkout too: told apart by its
    // first few characters, before the URL is made a path.
    if (!root ||
        url.startsWith("node_modules/", root.length) ||
        url.startsWith(".supercov/", root.length) ||
        url.includes("/node_modules/", root.length))
        return resolved;
    const copied = inCopy(fileURLToPath(url));
    return copied ? { ...resolved, url: pathToFileURL(copied).href } : resolved;
}
function initialize(data) {
    typescriptRequireHook = data?.typescriptRequireHook === true;
    supportFile = typeof data?.supportFile === "string" ? data.supportFile : undefined;
    missingFile = typeof data?.missingFile === "string" ? data.missingFile : undefined;
}
/** `Module._resolveFilename`, as an `import` is resolved: in the copy, and noted where it finds nothing. */
function resolvingInCopy(resolveFilename) {
    return function supercovNotedResolve(request, parent, ...rest) {
        try {
            const resolved = resolveFilename.call(this, request, parent, ...rest);
            return checkoutRoots.length && typeof resolved === "string" ? inCopy(resolved) ?? resolved : resolved;
        }
        catch (error) {
            if (error?.code === "MODULE_NOT_FOUND" && /^(?:\.{1,2}[\\/]|[\\/])/.test(request)) {
                try {
                    noteMissing(resolvePath(parent?.filename ? dirname(parent.filename) : process.cwd(), request));
                }
                catch {
                    // Not noted: the run says nothing of it, as before.
                }
            }
            throw error;
        }
    };
}
const packageTypes = new Map();
function packageType(directory) {
    if (packageTypes.has(directory))
        return packageTypes.get(directory);
    let type;
    try {
        type = JSON.parse(readFileSync(resolvePath(directory, "package.json"), "utf8")).type ?? "commonjs";
    }
    catch {
        const parent = dirname(directory);
        type = parent === directory ? "commonjs" : packageType(parent);
    }
    packageTypes.set(directory, type);
    return type;
}
// `node -r ts-node/register --test tests/a.test.ts` in a package without
// `"type"` passed alone and failed here with ERR_MODULE_NOT_FOUND on an
// extensionless import: the preload made Node load the entry point as an ES
// module, past the require hook that compiles it. A TypeScript file of a
// CommonJS package is given back to the CommonJS loader, where that hook is.
function throughRequireHook(resolved) {
    if (!typescriptRequireHook || !resolved?.url?.startsWith("file:") || resolved.url.includes("/node_modules/"))
        return resolved;
    if (!/\.(?:ts|tsx|cts)$/.test(resolved.url) || /\.d\.c?ts$/.test(resolved.url))
        return resolved;
    if (resolved.format === "module" || resolved.format === "module-typescript")
        return resolved;
    if (!resolved.url.endsWith(".cts") && packageType(dirname(fileURLToPath(resolved.url))) === "module")
        return resolved;
    return { ...resolved, format: "commonjs" };
}
// A specifier Supercov answers itself (`url`), or sends on as another
// (`next`, answered as it is); undefined for every other.
// Each `process.env` read is a call into the environment, and this runs for
// every module a process resolves. These switches only ever turn on (the
// preload sets SUPERCOV_INSIDE_PLAYWRIGHT as Playwright starts): read until
// on, then remembered.
const switchedOn = new Set();
function on(name) {
    if (switchedOn.has(name))
        return true;
    if (process.env[name] !== "1")
        return false;
    switchedOn.add(name);
    return true;
}
function redirected(specifier, context) {
    // Some transpilers preserve the source-relative runtime import while moving
    // only the transformed application file to an output directory. The
    // source-local copy keeps strict rootDir compilers happy; this fallback
    // resolves the emitted import to Supercov's generated runtime without
    // requiring the project's build to copy our helper directory.
    if (specifier.endsWith("/.supercov/node_modules/runtime.mjs") &&
        belongsToProject(context.parentURL)) {
        return {
            url: RUNTIME,
            shortCircuit: true,
        };
    }
    if (((specifier === "test" && belongsToProject(context.parentURL)) ||
        (specifier === "node:test" && registersTests(context.parentURL))) &&
        on("SUPERCOV_CJS_INTERCEPT")) {
        return {
            url: `${OWN_FILES}nodeTest.mjs`,
            shortCircuit: true,
        };
    }
    if (["assert", "node:assert", "assert/strict", "node:assert/strict"].includes(specifier) &&
        on("SUPERCOV_CJS_INTERCEPT") &&
        belongsToProject(context.parentURL)) {
        return {
            url: `${OWN_FILES}${specifier.endsWith("/strict") ? "nodeAssertStrict" : "nodeAssert"}.mjs`,
            shortCircuit: true,
        };
    }
    if (TARGET &&
        specifier === TARGET &&
        REPLACEMENT &&
        on("SUPERCOV_INSIDE_PLAYWRIGHT") &&
        (belongsToProject(context.parentURL) || registersPlaywrightTests(context.parentURL))) {
        if (process.env.SUPERCOV_DEBUG === "1") {
            console.error(`[supercov] redirected ${specifier} for ${context.parentURL}`);
        }
        if (REPLACEMENT.startsWith("file:")) {
            return { url: REPLACEMENT, shortCircuit: true };
        }
        // Relative to the project's root, not the process's directory: a
        // server Playwright starts from its config's folder imports
        // Playwright too.
        if (REPLACEMENT.startsWith(".")) {
            return {
                url: pathToFileURL(resolvePath(PROJECT_ROOT ?? process.cwd(), REPLACEMENT)).href,
                shortCircuit: true,
            };
        }
        return { next: REPLACEMENT };
    }
    return undefined;
}
async function resolve(specifier, context, nextResolve) {
    const redirect = redirected(specifier, context);
    if (redirect?.url)
        return redirect;
    if (redirect?.next)
        return nextResolve(redirect.next, context);
    try {
        return intoCopy(throughRequireHook(await nextResolve(specifier, context)));
    }
    catch (error) {
        if (error?.code === "ERR_MODULE_NOT_FOUND")
            noteMissingImport(specifier, context.parentURL, error);
        throw error;
    }
}
// Vitest starts a process or a thread for each test file, and a strong pass
// one for every copy of a file. Until its test file loads, or until a copy
// takes its assignment, each does the same: it loads Vitest, some 270
// modules, and a fifth of its start was Node finding their files again. The
// first worker writes where each was found (`path`), and the others read it.
// Only a dependency's import of a dependency or a built-in is written, and
// only up to there (`resolvedStart`): from then on Node answers, as a test may
// change what a specifier finds. It answers too where a program has module
// hooks of its own, and for a worker with other options than the first one's.
let start;
const START_ENDED = Symbol.for("supercov.resolvedStart");
function rememberStart(path) {
    const options = `${process.execArgv.join(" ")} ${process.env.NODE_OPTIONS ?? ""}`;
    if (!RESOLVE_HOOK || LOADERS.test(options))
        return;
    let kept;
    try {
        kept = JSON.parse(readFileSync(path, "utf8"));
    }
    catch {
        // The first of them: it finds each file itself.
    }
    if (kept && kept.options !== options)
        return;
    start = { found: kept?.found, noted: kept ? undefined : {} };
    // On `process`: it is the worker's also in a context Vitest makes for a
    // test file, which has a global object of its own.
    process[START_ENDED] = () => {
        const noted = start?.noted;
        start = undefined;
        delete process[START_ENDED];
        if (!noted || existsSync(path))
            return;
        // Threads of one process have its number.
        const partial = `${path}.${process.pid}-${builtin("node:worker_threads").threadId}`;
        try {
            mkdirSync(dirname(path), { recursive: true });
            writeFileSync(partial, JSON.stringify({ options, found: noted }));
            renameSync(partial, path);
        }
        catch {
            // The next worker finds each file itself too.
        }
    };
}
function startKey(context) {
    const parent = context.parentURL;
    if (!parent?.includes("/node_modules/") || Object.keys(context.importAttributes ?? {}).length)
        return undefined;
    return `${context.conditions?.join() ?? ""} ${parent}`;
}
function noteStart(key, specifier, resolved) {
    if (resolved.url.startsWith("node:") || resolved.url.includes("/node_modules/"))
        (start.noted[key] ??= {})[specifier] = [resolved.url, resolved.format];
}
// The same hooks run in the loading thread (`module.registerHooks`), where
// the next hook answers at once. There they see `require` calls too, which
// the hooks off the thread never did, and the CommonJS loader routes itself:
// a TypeScript file it was given back as CommonJS was compiled as JavaScript,
// past the handler ts-node/register installed for it.
function resolveSync(specifier, context, nextResolve) {
    // A built-in module Supercov changes is changed before it is imported.
    askBuiltin(specifier);
    if (context.conditions?.includes("require"))
        return nextResolve(specifier, context);
    const redirect = redirected(specifier, context);
    if (redirect?.url)
        return redirect;
    if (redirect?.next)
        return nextResolve(redirect.next, context);
    const key = start && !maps.hooked && startKey(context);
    const known = key && start.found?.[key]?.[specifier];
    if (known)
        return { url: known[0], format: known[1] ?? undefined, shortCircuit: true };
    try {
        const resolved = intoCopy(throughRequireHook(nextResolve(specifier, context)));
        if (!LOAD_HOOK)
            noteLoaded(resolved.url);
        if (key && start?.noted)
            noteStart(key, specifier, resolved);
        return resolved;
    }
    catch (error) {
        if (error?.code === "ERR_MODULE_NOT_FOUND")
            noteMissingImport(specifier, context.parentURL, error);
        throw error;
    }
}

// Node's own test coverage filters files by `--test-coverage-include` and
// `--test-coverage-exclude` globs relative to the working directory, and the
// instrumented copy's source map names the project's file, outside the
// isolated workspace the tests run in: `src/**` matched nothing, the report
// was empty and its thresholds passed with nothing checked. When those globs
// are given, the map this process caches names the copy's own path instead;
// its embedded original text is what Node reports. Nothing is written: other
// coverage tools read the file as it is on disk.
const NODE_COVERAGE_FILTERS = process.execArgv.some((argument) => /^--test-coverage-(?:include|exclude)(?:=|$)/.test(argument)) &&
    (Boolean(process.env.NODE_V8_COVERAGE) || process.execArgv.includes("--experimental-test-coverage"));
const INLINE_MAP = "//# sourceMappingURL=data:application/json;base64,";
function mapToCopy(source, filename) {
    if (typeof source !== "string" || !source.includes("__supercov"))
        return source;
    const at = source.lastIndexOf(INLINE_MAP);
    if (at < 0)
        return source;
    const end = source.indexOf("\n", at);
    const encoded = source.slice(at + INLINE_MAP.length, end < 0 ? undefined : end).trim();
    try {
        const map = JSON.parse(Buffer.from(encoded, "base64").toString("utf8"));
        if (!Array.isArray(map.sources) || map.sources.length !== 1)
            return source;
        map.sources = [filename.replace(/^.*[\\/]/, "")];
        return `${source.slice(0, at)}${INLINE_MAP}${Buffer.from(JSON.stringify(map)).toString("base64")}${end < 0 ? "" : source.slice(end)}`;
    }
    catch {
        return source;
    }
}

// ---- The copies' source maps ----------------------------------------------
// The last line of a file Supercov rewrote is its source map, so that a stack
// names the author's lines. It is longer than the file. Node decodes it as it
// loads the file, and most processes print no stack: that was a tenth of what
// measuring a suite of many small programs cost. Where these hooks see every
// module of a process, its maps are held: a file runs without its own and
// Node maps nothing. A stack that names such a file is written here, and
// whatever else asks Node for a map has it given then (sourceMaps.cjs).
const MAP_COMMENT = `\n${INLINE_MAP}`;
// Node looks up where a fatal error is in a file that says it has a map.
const HELD_COMMENT = "\n//# sourceMappingURL=held";
const IN_PACKAGE = /[\\/]node_modules[\\/]/;
// Node throws here what an import did not find in a module.
const LINKING = "node:internal/modules/esm/module_job";
// Options with which Node's debugger or its test coverage reads the maps.
// `node --test` gives each test file's process every option it has a value
// for, `--inspect-port` among them.
const READS_MAPS = /(?:^|\s)--(?:inspect(?:-brk|-wait)?|experimental-test-coverage)(?:[\s=]|$)/;
// Those that give Node module hooks to load a file by, in a thread of theirs.
const LOADERS = /(?:^|\s)--(?:experimental-)?loader(?:[\s=]|$)/;
/**
 * Whether this process runs code it was given in place of a file: on its
 * command line (`-e`), or through its standard input.
 */
const runsGivenCode = () => process._eval !== undefined ||
    ([undefined, "-"].includes(process.argv[1]) && !process.execArgv.includes("--test"));
/** Holds this process's maps, unless something reads them where these hooks do not see it. */
function holdMaps() {
    const { prepareStackTrace: nodeStack } = Error;
    const options = `${process.execArgv.join(" ")} ${process.env.NODE_OPTIONS ?? ""}`;
    if (!LOAD_HOOK || maps.support !== Module.getSourceMapsSupport() ||
        nodeStack?.name !== "ErrorPrepareStackTrace" || process.features.typescript === "transform" ||
        process.env.NODE_V8_COVERAGE || process.env.VSCODE_INSPECTOR_OPTIONS || runsGivenCode() ||
        READS_MAPS.test(options))
        return false;
    const asked = () => part("./sourceMaps.cjs");
    const { findSourceMap, setSourceMapsSupport } = Module;
    const { setSourceMapsEnabled } = process;
    const { getCallSites } = util;
    maps.setSourceMapsSupport = setSourceMapsSupport;
    maps.nodeStack = nodeStack;
    maps.hooked ||= LOADERS.test(options);
    maps.stack = {
        // By the name Node's own has.
        ErrorPrepareStackTrace(error, trace) {
            if (maps.asSites)
                return trace;
            if (!maps.others)
                for (let index = 0; index < trace.length; index++) {
                    const file = trace[index]?.getFileName?.();
                    if (heldFile(file) !== undefined || (index === 0 && file === LINKING))
                        return asked().stackOf(error, trace);
                }
            return nodeStack(error, trace);
        },
    }.ErrorPrepareStackTrace;
    let formatter = maps.stack;
    maps.formatter = {
        configurable: true,
        enumerable: false,
        get: () => formatter,
        set(value) {
            if (this !== Error)
                Object.defineProperty(this, "prepareStackTrace", { configurable: true, enumerable: true, writable: true, value });
            else {
                formatter = value;
                // Node writes the stacks itself, by the maps it has.
                if (typeof value !== "function")
                    release(true);
            }
        },
    };
    Object.defineProperty(Error, "prepareStackTrace", maps.formatter);
    hold();
    // A program that turns maps on has Node read each, and one that turns
    // them off has none but the copies'.
    const switched = (native, target, parameters) => {
        if (parameters[0] === false && !maps.others)
            return maps.needed ? undefined : hold();
        if (parameters[0] === true)
            release();
        return Reflect.apply(native, target, parameters);
    };
    Object.assign(Module, {
        findSourceMap(...parameters) {
            if (maps.holding)
                asked().giveNode(parameters[0]);
            return Reflect.apply(findSourceMap, this, parameters);
        },
        setSourceMapsSupport(...parameters) {
            return switched(setSourceMapsSupport, this, parameters);
        },
    });
    process.setSourceMapsEnabled = {
        setSourceMapsEnabled(...parameters) {
            return switched(setSourceMapsEnabled, this, parameters);
        },
    }.setSourceMapsEnabled;
    util.getCallSites = {
        getCallSites(...parameters) {
            return asked().mappedCallSites(getCallSites, parameters);
        },
    }.getCallSites;
    // What Node prints of a fatal error it puts together after this, and
    // after the listeners for the end of the process.
    process.on("uncaughtExceptionMonitor", (error) => {
        release();
        if (process.listenerCount("uncaughtException") === 0 && !process.hasUncaughtExceptionCaptureCallback() && builtin("node:worker_threads").isMainThread)
            process.once("exit", () => asked().correctFatal(error));
    });
    // An error that leaves a script has the line it is from put before its
    // stack, by the maps Node has.
    onBuiltin("vm", ({ Script: { prototype } }) => {
        for (const name of ["runInContext", "runInNewContext", "runInThisContext"])
            beforeUse(prototype, name, () => release(true));
    });
    // A debugger is told of a file's map as the file is compiled, and what is
    // typed at a prompt runs as a script does.
    for (const name of ["inspector", "inspector/promises", "repl"])
        onBuiltin(name, () => release(true));
    return true;
}
/** Calls `first` before a program first gets the function `name` of `target`. */
function beforeUse(target, name, first) {
    const native = Object.getOwnPropertyDescriptor(target, name);
    Object.defineProperty(target, name, {
        configurable: true,
        enumerable: native.enumerable,
        get() {
            Object.defineProperty(target, name, native);
            first();
            return native.value;
        },
        set(value) {
            Object.defineProperty(this, name, this === target ? { ...native, value } : { configurable: true, enumerable: true, writable: true, value });
        },
    });
}
function hold() {
    maps.holding = true;
    maps.setSourceMapsSupport(false);
}
/** Has Node read maps itself from here on, those held first: for good, if something needs that. */
function release(needed = false) {
    maps.needed ||= needed;
    if (maps.holding)
        part("./sourceMaps.cjs").release();
}
/** There are maps of another's: Node reads them all, and writes the stacks. */
function leaveToNode() {
    if (maps.stack === undefined || maps.others)
        return;
    release();
    maps.others = true;
    if (Object.getOwnPropertyDescriptor(Error, "prepareStackTrace")?.get !== maps.formatter.get)
        return;
    const value = Error.prepareStackTrace;
    Object.defineProperty(Error, "prepareStackTrace", { configurable: true, enumerable: false, writable: true, value: value === maps.stack ? maps.nodeStack : value });
}
/**
 * Before the program is given Node's own `assert`. What that says of a failed
 * `assert(value)` is the call as its line has it, found through the map of
 * the file. Only in a file that is measured is there more in the call than
 * the author wrote.
 */
function beforeNodeAsserts(file) {
    if (file !== undefined && (file.asserts ??= isMeasured(file) && file.code.includes("assert")))
        release(true);
}
/** What runs of one of the project's files: its code, without its map where that is held. */
function withoutMap(name, source, file = splitMap(source)) {
    if (file === undefined) {
        // Not a file of Supercov's: a map of a tool's is Node's to read.
        if (source.includes("sourceMappingURL="))
            leaveToNode();
        return source;
    }
    file.given = !maps.holding;
    maps.held.set(name, file);
    return maps.holding ? heldText(file) : source;
}
const heldText = (file) => file.text ??= file.code + HELD_COMMENT;
/** A file's code and the comment at its end with its map; undefined for a file without one. */
function splitMap(source) {
    // From the front: a string is searched from its end one character at a
    // time, and most of the file is there, in its map.
    let at;
    let end = 0;
    do {
        at = source.indexOf(MAP_COMMENT, end);
        if (at < 0)
            return undefined;
        end = source.indexOf("\n", at + MAP_COMMENT.length);
    } while (end >= 0 && end < source.length - 1);
    if (typeof source === "string")
        return { code: source.slice(0, at), map: source.slice(at) };
    return { code: decoded(source.subarray(0, at)), map: source.subarray(at) };
}
/** Bytes of a module as Node decodes them. */
function decoded(bytes) {
    const text = bytes.toString("utf8");
    return text.charCodeAt(0) === 0xFEFF ? text.slice(1) : text;
}
/** Whether a file's map is for Supercov to hold, or to give to Node. */
const holdsMapOf = (name) => maps.stack !== undefined && !maps.others && !IN_PACKAGE.test(name);
/** The text of the last file that was required, and of each that is imported, until it is compiled. */
let required;
const imported = new Map();
/** What a CommonJS file is compiled from. */
function compiled(text, file) {
    const asRequired = text === required;
    const asImported = imported.get(file);
    required = undefined;
    imported.delete(file);
    if (!holdsMapOf(file))
        return text;
    if (text === asImported?.text)
        return withoutMap(file, text, asImported.file);
    if (asRequired)
        return withoutMap(file, text);
    if (!text.includes("sourceMappingURL="))
        return text;
    // A tool can have read the file itself. Any other text is one of the
    // tool's, by a map of its own, which may have read the file's.
    let read;
    try {
        read = readFileSync(file, "utf8");
    }
    catch {
        // Code that is in no file.
    }
    if (read === text)
        return withoutMap(file, text);
    leaveToNode();
    return text;
}

async function load(url, context, nextLoad) {
    return loaded(url, await nextLoad(url, context));
}
// Every module this process loads, required or imported: a server's runtime
// rescans the module cache for new ones only when this moved. A built-in
// (`node:path`) is never an entry of that cache, so it does not move it: a
// Next server requires `path` on nearly every request, and every request
// rescanned hundreds of keys for nothing.
function countLoad() {
    globalThis.__SUPERCOV_MODULE_LOADS__ = (globalThis.__SUPERCOV_MODULE_LOADS__ ?? 0) + 1;
}
// While Node reads a module's file: the copy, whoever asked for the module.
// A read of a test's own is told from this one by its stack (sourceText.cjs),
// which costs more than the read.
let loading = false;
const isLoading = () => loading;
function loadSync(url, context, nextLoad) {
    if (!url.startsWith("node:"))
        countLoad();
    const isRequired = context.conditions?.includes("require");
    if (!isRequired && url === RUNTIME)
        return { format: "module", shortCircuit: true, source: runtimeExports() };
    const outer = loading;
    loading = true;
    let result;
    try {
        if (!isRequired && context.format == null && readsAsNode() && url.startsWith("file:") && !IN_PACKAGE.test(url))
            return loadUntyped(url, context, nextLoad);
        result = nextLoad(url, context);
    }
    finally {
        loading = outer;
    }
    if (!isRequired)
        return loaded(url, result);
    // Compiled by `Module.prototype._compile`, as `compiled` has it.
    required = result.source;
    return result;
}
/** Whether a file is loaded here as Node reads it, with no function or hook of the program's to see that. */
const readsAsNode = () => maps.holding && !maps.hooked && fs.readFileSync === maps.readFileSync;
/**
 * Loads a file that neither its name nor its package calls a CommonJS or an
 * ES module. Node compiles it to find out, and again to run it, and has one
 * entry for it in its compile cache. With the map in the one text and not in
 * the other, no process found what it could use there: each compiled the file
 * anew, and wrote the entry as it ended. So Node finds out by the text that
 * runs.
 */
function loadUntyped(url, context, nextLoad) {
    const source = readFileSync(new URL(url));
    const file = splitMap(source);
    const result = nextLoad(url, { ...context, source: file === undefined ? source : heldText(file) });
    return loaded(url, { ...result, source }, file);
}
// Supercov's own ES modules import the runtime this process has, which is
// loaded as CommonJS (`part`): a process never has two.
function runtimeExports() {
    const own = `process[Symbol.for(${JSON.stringify(`supercov ${OWN_FILES}`)})]`;
    return `export const { ${Object.keys(part("./runtime.mjs")).join(", ")} } = ${own}.part("./runtime.mjs");\n`;
}
function loaded(url, result, file) {
    noteLoaded(url);
    if (result.source == null || !url.startsWith("file:"))
        return result;
    if (!NODE_COVERAGE_FILTERS) {
        const isModule = result.format === "module" || result.format === "module-typescript";
        if (!(isModule || result.format === "commonjs") || !holdsMapOf(url))
            return result;
        const { source: bytes } = result;
        const source = typeof bytes === "string" ? bytes : Buffer.from(bytes.buffer ?? bytes, bytes.byteOffset, bytes.byteLength);
        if (isModule) {
            const text = withoutMap(url, source, file);
            return typeof text === "string" ? { ...result, source: text } : result;
        }
        // Its map stays until the file is compiled: a tool can have a part in
        // that.
        const text = typeof source === "string" ? source : decoded(source);
        imported.set(fileURLToPath(url), { text, file });
        return { ...result, source: text };
    }
    const text = typeof result.source === "string" ? result.source : Buffer.from(result.source).toString("utf8");
    const mapped = mapToCopy(text, fileURLToPath(url));
    return mapped === text ? result : { ...result, source: mapped };
}

// Whether this thread can have the resolve hook, and nothing here needs a
// `load` hook it cannot have. The hooks are in a thread of their own if not.
const RESOLVE_HOOK = typeof registerHooks === "function" && (LOAD_HOOK || !NODE_COVERAGE_FILTERS);

module.exports = {
    LINKING,
    LOAD_HOOK,
    NODE_COVERAGE_FILTERS,
    RESOLVE_HOOK,
    beforeNodeAsserts,
    compiled,
    countLoad,
    heldText,
    holdMaps,
    initialize,
    isLoading,
    leaveToNode,
    load,
    loadSync,
    mapToCopy,
    release,
    rememberStart,
    resolve,
    resolveSync,
    resolvingInCopy,
    splitMap,
};

},
"./nodeAssert.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const nativeAssert = require("node:assert");
const { createNodeAssertAdapter, setStrictAssertAdapter } = require("./nodeAssertAdapter.cjs");
const adapter = createNodeAssertAdapter(nativeAssert, "node:assert");
const strictAdapter = createNodeAssertAdapter(nativeAssert.strict, "node:assert/strict");
setStrictAssertAdapter(adapter, strictAdapter);
setStrictAssertAdapter(strictAdapter, strictAdapter);

module.exports = adapter;

},
"./nodeAssertAdapter.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const loose = require("node:assert");
const { relative, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { part } = require("./processStart.cjs");
const { withNodeAssertionPhase } = require("./runtime.mjs");
const ASSERTION_METHODS = new Set([
    "deepEqual",
    "deepStrictEqual",
    "doesNotMatch",
    "doesNotReject",
    "doesNotThrow",
    "equal",
    "fail",
    "ifError",
    "match",
    "notDeepEqual",
    "notDeepStrictEqual",
    "notEqual",
    "notStrictEqual",
    "ok",
    "partialDeepStrictEqual",
    "rejects",
    "strictEqual",
    "throws",
]);
function assertionSource(boundary) {
    // Omit our own frames by function identity, not basename: a user's helper
    // may itself be called runtime.mjs or nodeAssertAdapter.cjs. Never search
    // deeper for a plausible-looking caller when the immediate frame is opaque.
    // A loader may have transformed this file without composing source maps.
    // Qualify stack coordinates so they cannot masquerade as the original
    // source positions emitted by lexical probes and used for oracle matching.
    try {
        const place = calledFrom(boundary);
        if (!place)
            return undefined;
        const file = place.file.startsWith("file:") ? fileURLToPath(place.file) : place.file;
        const roots = [process.env.SUPERCOV_PROJECT_ROOT, process.env.SUPERCOV_SOURCE_PROJECT_ROOT, process.cwd()].filter(Boolean);
        for (const root of roots) {
            const path = relative(root, file);
            if (path !== ".." && !path.startsWith(`..${sep}`) && !/^(?:[A-Za-z]:|[\\/])/.test(path))
                return `runtime-stack:${path.split(sep).join("/")}:${place.line}:${place.column}`;
        }
        return `runtime-stack:${file.split(sep).join("/")}:${place.line}:${place.column}`;
    }
    catch {
        // Custom stack formatters must not change the user's assertion outcome.
        return undefined;
    }
}
function calledFrom(boundary) {
    const { framesAbove, placeOf } = part("./runnerEvidence.cjs");
    const sites = framesAbove(boundary, Math.min(Error.stackTraceLimit, 1));
    if (sites !== undefined)
        return sites.length > 0 ? placeOf(sites[0]) : undefined;
    const error = {};
    Error.captureStackTrace(error, boundary);
    if (typeof error.stack !== "string")
        return undefined;
    const entry = error.stack.split("\n")[1]?.trim();
    const match = entry && /(?:^at (?:async )?| \()((?:file:\/\/\/|\/|[A-Za-z]:[\\/]).*):(\d+):(\d+)\)?$/.exec(entry);
    return match ? { file: match[1], line: match[2], column: match[3] } : undefined;
}
function wrapAssertion(original, operation, run = Reflect.apply) {
    return new Proxy(original, {
        apply: function assertionApply(target, thisArgument, argumentsList) {
            return withNodeAssertionPhase(operation, () => assertionSource(assertionApply), () => run(target, thisArgument, argumentsList, assertionApply));
        },
    });
}
// A failed `assert(value)` says what was called, which Node reads where the
// function was called from: here (sourceMaps.cjs). Node's words go in as the
// author's would, or, where there are none, what Node says without them.
function truthy(target, thisArgument, argumentsList, above) {
    const [value, message] = argumentsList;
    if (value || argumentsList.length === 0 || (message !== undefined && message !== null))
        return Reflect.apply(target, thisArgument, argumentsList);
    const text = part("./sourceMaps.cjs").assertionText(target, value, above);
    if (text === undefined)
        throw new loose.AssertionError({ actual: value, expected: true, operator: "==", stackStartFn: above });
    try {
        return Reflect.apply(target, thisArgument, [value, text]);
    }
    catch (error) {
        error.generatedMessage = true;
        throw error;
    }
}
// `assert.match` and `assert.doesNotMatch` run one function of Node's, as
// `rejects` and `throws` do, and before the `Assert` class (22.19, 24.6) that
// tells them apart by the function on `assert` itself, which is the adapter's
// here: every `match` was judged as a `doesNotMatch`, and a missing rejection
// reported as a missing exception. `match` finds Node's own there while it
// runs; the others wait for a promise, so what they report is corrected.
const byIdentity = loose.Assert ? {} : {
    match(target, thisArgument, argumentsList) {
        const adapted = Reflect.getOwnPropertyDescriptor(loose, "match");
        Reflect.defineProperty(loose, "match", { ...adapted, value: target });
        try {
            return Reflect.apply(target, thisArgument, argumentsList);
        }
        finally {
            Reflect.defineProperty(loose, "match", adapted);
        }
    },
    rejects: ofRejection,
    doesNotReject: ofRejection,
};
async function ofRejection(target, thisArgument, argumentsList) {
    try {
        return await Reflect.apply(target, thisArgument, argumentsList);
    }
    catch (error) {
        if (error instanceof loose.AssertionError && error.operator === target.name)
            for (const text of ["stack", "message"])
                error[text] = error[text].replace(/(?<=Missing expected |Got unwanted )exception/, "rejection");
        throw error;
    }
}
function wrapAssertInstance(instance, operation) {
    const cache = new Map();
    return new Proxy(instance, {
        get(target, property, receiver) {
            const value = Reflect.get(target, property, receiver);
            if (typeof value !== "function" || !ASSERTION_METHODS.has(String(property)))
                return value;
            const existing = cache.get(property);
            if (existing)
                return existing;
            const wrapped = wrapAssertion(value.bind(target), `${operation}.${String(property)}`, property === "ok" ? truthy : undefined);
            cache.set(property, wrapped);
            return wrapped;
        },
    });
}
function wrappedAssertConstructor(original, operation) {
    return new Proxy(original, {
        construct(target, argumentsList, newTarget) {
            return wrapAssertInstance(Reflect.construct(target, argumentsList, newTarget), operation);
        },
    });
}
function createNodeAssertAdapter(native, moduleName) {
    const adapter = wrapAssertion(native, `${moduleName}.ok`, truthy);
    const nativeRecord = native;
    for (const property of Reflect.ownKeys(nativeRecord)) {
        if (["name", "length", "prototype", "arguments", "caller"].includes(String(property)))
            continue;
        const descriptor = Reflect.getOwnPropertyDescriptor(nativeRecord, property);
        if (!descriptor)
            continue;
        let value = descriptor.value;
        if (typeof value === "function" && ASSERTION_METHODS.has(String(property)))
            value = wrapAssertion(value, `${moduleName}.${String(property)}`, property === "ok" ? truthy : byIdentity[property]);
        else if (property === "Assert" && typeof value === "function")
            value = wrappedAssertConstructor(value, `${moduleName}.Assert`);
        try {
            Reflect.defineProperty(adapter, property, {
                ...descriptor,
                value,
            });
        }
        catch {
            // Exotic builtin descriptors are not required for assertion dispatch.
        }
    }
    return adapter;
}
function setStrictAssertAdapter(adapter, strict) {
    Reflect.defineProperty(adapter, "strict", {
        configurable: true,
        enumerable: true,
        value: strict,
        writable: true,
    });
}

module.exports = { createNodeAssertAdapter, setStrictAssertAdapter };

},
"./nodeAssertStrict.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const nativeAssert = require("node:assert/strict");
const { createNodeAssertAdapter, setStrictAssertAdapter } = require("./nodeAssertAdapter.cjs");
const adapter = createNodeAssertAdapter(nativeAssert, "node:assert/strict");
setStrictAssertAdapter(adapter, adapter);

module.exports = adapter;

},
"./nodeTest.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { askBuiltin, heldFile, maps, part, pathOf } = require("./processStart.cjs");
// Node's test runner takes `child_process`'s functions as it loads, so those
// are changed first, as they are when the program asks for `node:test`.
askBuiltin("test");
const { AsyncLocalStorage } = require("node:async_hooks");
const native = require("node:test");
const { pathToFileURL } = require("node:url");
const vm = require("node:vm");
const { beginBufferedServerEvidence, coverageCarrier, flushBufferedServerEvidence, takeNodeAssertionPhases, withCoverageCarrier, withStackRoom, } = require("./runtime.mjs");
const { registrationLocation, runnerExecutionScope, runnerTestId, stackAsWritten, writeRunnerEvidence, } = require("./runnerEvidence.cjs");
const { strongJob } = require("./strongJob.cjs");

// Milliseconds, by a clock taken before a test can replace it. Reading the
// global `performance` would load all of `node:perf_hooks` in every process.
const { hrtime, nextTick } = process;
function clock() {
    const [seconds, nanoseconds] = hrtime();
    return seconds * 1e3 + nanoseconds / 1e6;
}
function callbackIndex(args) {
    for (let index = args.length - 1; index >= 0; index -= 1)
        if (typeof args[index] === "function")
            return index;
    return -1;
}
// By this one's name `tellsAll` (runnerEvidence.cjs) knows the frame below a
// test's or a suite's.
function callBody(callback, receiver, args) {
    return Reflect.apply(callback, receiver, args);
}
function testName(args, callback) {
    return typeof args[0] === "string" ? args[0] : callback.name || "anonymous test";
}
function testOptions(args, index) {
    const candidate = args.slice(0, index).find((value) => value && typeof value === "object" && !Array.isArray(value));
    return candidate;
}
// node:test derives a test's reported location from the direct caller of the
// registration call, and the adapter is that caller: every failing test
// reported "test at .../nodeTest.cjs". A compiled trampoline carrying the
// user's call site as its script origin registers the test instead, so the
// runner sees the location a direct call would have produced. The padded
// second line puts the call expression at the user's exact line and column.
const registrationCalls = new Map();
function compiledCall(filename, source, parameters, lineOffset) {
    try {
        return vm.compileFunction(source, [...parameters, "original", "args"], { filename, lineOffset });
    }
    catch {
        return undefined;
    }
}
// Where a file's text may register a test. What it finds that registers none
// is never called, and what it does not find is compiled when it is.
const REGISTRATIONS = /\b(?:describe|expectFailure|it|only|skip|suite|test|todo)\(/g;
// One trampoline for all of them: V8 takes about as long to make it as it
// takes for the one call of the trampoline for one.
function compileRegistrations(filename, calls) {
    // An ES module is held by its URL.
    const { code } = heldFile(filename) ?? heldFile(pathToFileURL(filename).href) ?? {};
    if (code === undefined)
        return;
    const places = [];
    let source = "switch (place) {";
    let line = 1;
    let start = 0;
    for (const { index } of code.matchAll(REGISTRATIONS)) {
        const last = line;
        for (let end = code.indexOf("\n", start); end !== -1 && end < index; end = code.indexOf("\n", start)) {
            line += 1;
            start = end + 1;
        }
        if (line === last)
            continue;
        source += `case ${places.length}: return (${"\n".repeat(line - last)}${" ".repeat(index - start)}original(...args));`;
        places.push(`${line}:${index - start + 1}`);
    }
    const call = compiledCall(filename, `${source}}`, ["place"], 0);
    if (call !== undefined)
        for (const [index, place] of places.entries())
            calls.set(place, calls.get(place) ?? ((original, args) => call(index, original, args)));
}
function registrationAt({ file, line, column }) {
    if (!file || line === undefined || column === undefined || line < 2)
        return undefined;
    const filename = pathOf(file) ?? file;
    let calls = registrationCalls.get(filename);
    if (calls === undefined)
        registrationCalls.set(filename, calls = new Map());
    const place = `${line}:${column}`;
    // A file that registers from a third place registers from many.
    if (!calls.has(place) && calls.size === 2)
        compileRegistrations(filename, calls);
    if (!calls.has(place))
        calls.set(place, compiledCall(filename, `return (\n${" ".repeat(Math.max(0, column - 1))}original(...args));`, [], line - 2));
    return calls.get(place);
}
// A failing test's stack was captured while Supercov's wrappers were on the
// call path and while the code ran inside the mirrored workspace. Neither is
// part of the user's program: drop adapter frames and map workspace paths
// back to the source project so the report matches an uninstrumented run.
const restoredErrors = new WeakSet();
function restoreUserError(error, depth = 0) {
    if (depth > 4 ||
        !error ||
        typeof error !== "object" ||
        restoredErrors.has(error))
        return error;
    restoredErrors.add(error);
    const workspaceRoot = process.env["SUPERCOV_PROJECT_ROOT"];
    const sourceRoot = process.env["SUPERCOV_SOURCE_PROJECT_ROOT"];
    const remap = (text) => workspaceRoot && sourceRoot && workspaceRoot !== sourceRoot
        ? text.split(workspaceRoot).join(sourceRoot)
        : text;
    try {
        if (typeof error.stack === "string")
            error.stack = stackAsWritten(error.stack);
        if (typeof error.message === "string")
            error.message = remap(error.message);
    }
    catch {
        // Frozen or accessor-backed errors keep their original form.
    }
    try {
        restoreUserError(error.cause, depth + 1);
        if (Array.isArray(error.errors))
            for (const aggregated of error.errors)
                restoreUserError(aggregated, depth + 1);
    }
    catch {
        // A throwing accessor never replaces the user's error.
    }
    return error;
}
// The describe/suite blocks a test is registered in: their names, outermost
// first, what they mark the tests in them as, and the one file of the
// project's that led to them, where one did. A test is named by them as
// Vitest, Jest and Playwright name theirs, so two tests with one name in
// different suites stay apart, and `tests affected --names` gives what
// --test-name-pattern matches. A store rather than a stack: an async suite
// registers tests after it awaits.
const suites = new AsyncLocalStorage();
// The tests whose bodies have started, by their scope and by their context.
const started = new WeakMap();
/** The test whose code is running, or else the suite, where there is either. */
const enclosing = () => started.get(coverageCarrier().scope) ?? suites.getStore();
// A suite marked todo or skip marks every test inside it, as node:test counts
// them: `describe.todo` tests run, and are todo whatever they do.
const MARKS = { skip: "skipped", todo: "todo" };
// `test.skip` and the like, each a registration of its own.
const VARIANTS = ["skip", "todo", "only", "expectFailure"];
function markOf(options, mark) {
    if (mark === "skipped" || options?.skip)
        return "skipped";
    if (mark === "todo" || options?.todo)
        return "todo";
    return undefined;
}
function suiteName(args, callback) {
    return typeof args[0] === "string" ? args[0] : callback.name || "<anonymous>";
}
function wrappedSuite(original, mark) {
    const wrapped = function supercovNodeSuite(...args) {
        const index = callbackIndex(args);
        if (index < 0)
            return Reflect.apply(original, this, args);
        const callback = args[index];
        const outer = suites.getStore();
        const around = enclosing();
        const { caller, only } = registrationLocation(supercovNodeSuite, around?.only);
        const suite = {
            path: [...(outer?.path ?? []), suiteName(args, callback)],
            mark: outer?.mark ?? markOf(testOptions(args, index), mark),
            only,
        };
        if (around)
            around.goesOn = true;
        const next = [...args];
        next[index] = function supercovNodeSuiteCallback(...callbackArgs) {
            return suites.run(suite, () => callBody(callback, this, callbackArgs));
        };
        // node:test reports a suite at its direct caller, as it does a test.
        const registration = registrationAt(caller);
        if (registration)
            return registration(this === undefined ? original : original.bind(this), next);
        return Reflect.apply(original, this, next);
    };
    for (const property of VARIANTS) {
        const member = original[property];
        if (typeof member === "function")
            Object.defineProperty(wrapped, property, {
                configurable: true,
                enumerable: true,
                value: wrappedSuite(member, MARKS[property]),
            });
    }
    return wrapped;
}
// A test is over once its hooks have run, and nothing of Node's says so but
// what it does next: starting another test or a hook, or handing the event
// loop on. A hook of Supercov's own on each test said it too, and Node makes a
// whole test of a hook. So what the last test to finish recorded waits for
// that, and by then its context has the result Node gives it.
let finished;
let awaited = false;
function writeFinished() {
    const write = finished;
    finished = undefined;
    write?.();
}
function whenOver(write) {
    writeFinished();
    finished = write;
    if (awaited)
        return;
    awaited = true;
    nextTick(() => {
        awaited = false;
        writeFinished();
    });
}
// The tests that have started and are not over. Node gives up one whose time
// has run out, and one whose own hook throws, which keeps the rest of its
// hooks from running, Supercov's among them: it is written as the process ends.
const unfinished = new Set();
globalThis.__SUPERCOV_BUFFER_FLUSHERS__.add(() => {
    writeFinished();
    for (const { givenUp, write } of unfinished)
        if (givenUp())
            write();
});
// What a test does through its context is seen on the class all contexts are
// of: the one a test is given, its `this` and `getTestContext()` are one.
// A context whose test has not started, as a beforeEach hook has it, is Node's.
let contextClass;
let addAfterHook;
function adaptContexts(context) {
    const prototype = Object.getPrototypeOf(context);
    if (prototype === contextClass)
        return;
    contextClass = prototype;
    addAfterHook = prototype.after;
    for (const name of Object.getOwnPropertyNames(prototype)) {
        const { value: native, get } = Object.getOwnPropertyDescriptor(prototype, name);
        const adapted = (member) => Object.defineProperty(prototype, name, { __proto__: null, ...member });
        // These are Node's own, which a measured file may call.
        if (name === "assert" && get)
            adapted({ get() {
                    if (maps.holding)
                        for (const file of maps.held.values())
                            part("./moduleHooks.cjs").beforeNodeAsserts(file);
                    return Reflect.apply(get, this, []);
                } });
        else if (typeof native !== "function" || ENDS_WITH_BODY.has(name))
            continue;
        else if (name === "test")
            adapted({ value: wrappedRegistration(native, true) });
        else if (["after", "before", "afterEach", "beforeEach"].includes(name))
            adapted({ value: restoringHook(native, name, true) });
        else
            adapted({ value(...args) {
                    const running = started.get(this);
                    if (running && MARKS[name])
                        running.status = MARKS[name];
                    else if (running)
                        running.goesOn = true;
                    return Reflect.apply(native, this, args);
                } });
    }
}
// Methods of a context that leave nothing to do after the test's body. One not
// known here does, as hooks, subtests and a plan it waits for do.
const ENDS_WITH_BODY = new Set(["constructor", "diagnostic", "log", "runOnly", "waitFor"]);
// Whether a hook was registered that runs after each test: such a test's time
// has the hook's in it.
let afterEachTest = false;
const registrationCounts = new Map();
function wrappedRegistration(original, ofContext = false, forcedStatus = undefined) {
    const wrapped = function supercovNodeTest(...args) {
        const index = callbackIndex(args);
        // `test.todo("name")` and `it.todo("name")` have no body and are still
        // tests the runner counts.
        const callback = index < 0 ? {} : args[index];
        const parent = ofContext ? started.get(this) : undefined;
        const around = parent ?? enclosing();
        if (around)
            around.goesOn = true;
        const { caller, test: location, only } = registrationLocation(supercovNodeTest, around?.only);
        const register = (given) => {
            const registration = registrationAt(caller);
            return registration
                ? registration(this === undefined ? original : original.bind(this), given)
                : Reflect.apply(original, this, given);
        };
        if (ofContext && !parent)
            return register(args);
        const suite = suites.getStore();
        const identity = {
            runner: "node:test",
            name: parent
                ? testName(args, callback)
                : [...(suite?.path ?? []), testName(args, callback)].join(" > "),
            ...(parent ? { parentTestId: parent.scope.testId } : {}),
            ...location,
            // Source-map producers disagree about whether a call expression maps to
            // its first token or the first token on its source line. The line and
            // dynamic test name are stable across ahead-of-run and build-tool
            // transforms; the mapped column is not. Canonicalize it so the same test
            // keeps one identity when esbuild, Babel, SWC, or TypeScript rewrites it.
            ...(location.line === undefined ? {} : { column: 1 }),
        };
        // Allocate at registration, never callback completion: concurrent tests
        // can finish in any order. Count each source/name within its parent.
        if (!parent) {
            const counted = Symbol.for("supercov.nodeTestRegistrations");
            globalThis[counted] = (globalThis[counted] ?? 0) + 1;
        }
        const firstId = runnerTestId(identity);
        const registrationOrdinal = registrationCounts.get(firstId) ?? 0;
        registrationCounts.set(firstId, registrationOrdinal + 1);
        identity.registrationOrdinal = registrationOrdinal;
        const scope = runnerExecutionScope(identity, registrationOrdinal === 0 ? firstId : undefined);
        const options = testOptions(args, index < 0 ? args.length : index);
        const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
        const marked = suite?.mark ?? markOf(options, forcedStatus);
        if (index < 0) {
            writeRunnerEvidence(identity, marked ?? "passed", scope, evidenceDirectory);
            return register(args);
        }
        // A strong pass's job runs its own tests; a subtest runs with its
        // parent, as it does without Supercov.
        const job = strongJob();
        if (job && !parent && !job.selects(identity.file, scope.testId)) {
            const skipped = [...args];
            skipped[index] = () => { };
            const at = skipped.findIndex((value, place) => place < index && value === options);
            if (at >= 0)
                skipped[at] = { ...options, skip: true };
            else
                skipped.splice(index, 0, { skip: true });
            return Reflect.apply(original, this, skipped);
        }
        if (marked)
            writeRunnerEvidence(identity, marked, scope, evidenceDirectory);
        const next = [...args];
        const execute = (context, done) => {
            writeFinished();
            // A test or its hooks may intentionally modify Supercov's public
            // environment while testing integrations. Keep this attempt's transport
            // destination fixed to the value present when the test was registered.
            beginBufferedServerEvidence(scope);
            // How long the test took, its t.after callbacks included: a
            // strong pass orders a mutant's test files and sets its limits
            // by it, and took every node:test test for 1 s without it.
            const begun = clock();
            const job = strongJob();
            // A strong pass's job stops at its first failure.
            if (job?.stopped && !marked) {
                writeRunnerEvidence(identity, "skipped", scope, evidenceDirectory);
                return context.skip();
            }
            const running = {
                scope,
                only,
                // A todo test runs, and stays todo whether its body passes or fails.
                status: marked ?? "passed",
                goesOn: options?.plan !== undefined,
                givenUp,
                write,
            };
            started.set(scope, running);
            started.set(context, running);
            unfinished.add(running);
            adaptContexts(context);
            function failed() {
                if (running.status !== "todo")
                    running.status = "failed";
            }
            // Only while it runs: Node aborts the signal of every test that is over.
            function givenUp() {
                const given = Boolean(context.error || context.signal?.aborted);
                if (given)
                    failed();
                return given;
            }
            function write(took) {
                unfinished.delete(running);
                let { status } = running;
                // Node fails a test after its body too, for a hook, a subtest
                // or a plan, and passes one that was expected to fail.
                // Before 20.12 and 21.7 its context does not say.
                if ((status === "passed" || status === "failed") && (context.passed || context.error))
                    status = context.passed ? "passed" : "failed";
                if (status === "failed")
                    job?.fail();
                const reached = flushBufferedServerEvidence(scope, Boolean(evidenceDirectory));
                writeRunnerEvidence(identity, status, scope, evidenceDirectory, takeNodeAssertionPhases(scope), reached, false, took);
            }
            let ended = false;
            const finishBody = () => {
                if (ended)
                    return;
                ended = true;
                const over = () => {
                    const took = clock() - begun;
                    whenOver(() => write(took));
                };
                // User t.after callbacks run after the body. Register last so
                // their assertions and cleanup probes are part of this attempt.
                // Node runs no more hooks of a test it has given up.
                if (!givenUp() && (running.goesOn || afterEachTest))
                    Reflect.apply(addAfterHook, context, [over]);
                else
                    over();
            };
            try {
                if (callback.length >= 2) {
                    const callbackDone = (error) => {
                        if (error) {
                            failed();
                            restoreUserError(error);
                        }
                        finishBody();
                        done?.(error);
                    };
                    return withStackRoom(() => withCoverageCarrier({ version: 1, scope }, () => callBody(callback, context, [context, callbackDone])));
                }
                const result = withStackRoom(() => withCoverageCarrier({ version: 1, scope }, () => callBody(callback, context, [context])));
                if (result && typeof result.then === "function")
                    return Promise.resolve(result).then((value) => {
                        finishBody();
                        return value;
                    }, (error) => {
                        failed();
                        finishBody();
                        throw restoreUserError(error);
                    });
                finishBody();
                return result;
            }
            catch (error) {
                failed();
                finishBody();
                throw restoreUserError(error);
            }
        };
        // node:test uses callback arity to distinguish promise/synchronous tests
        // from the legacy done-callback form. Preserve it exactly.
        next[index] = callback.length >= 2
            ? function supercovNodeTestDoneCallback(context, done) {
                return execute(context, done);
            }
            : function supercovNodeTestCallback(context) {
                return execute(context);
            };
        return register(next);
    };
    for (const property of VARIANTS) {
        const member = original[property];
        if (typeof member === "function")
            Object.defineProperty(wrapped, property, {
                configurable: true,
                enumerable: true,
                value: wrappedRegistration(member, ofContext, MARKS[property]),
            });
    }
    return wrapped;
}
// Shared hooks get their own setup scope. Their execution is visible but is
// never silently copied into every test. t.after and other per-test hooks are
// the test's whose context they are registered through.
function restoringHook(original, hookName, ofContext = false) {
    return function supercovNodeTestHook(...args) {
        const index = callbackIndex(args);
        const owned = ofContext ? started.get(this) : undefined;
        if (index < 0 || (ofContext && !owned)) return Reflect.apply(original, this, args);
        const scope = owned?.scope;
        const callback = args[index];
        const around = owned ?? enclosing();
        if (around)
            around.goesOn = true;
        if (hookName === "afterEach")
            afterEachTest = true;
        const { test: location } = registrationLocation(supercovNodeTestHook, around?.only);
        let invocation = 0;
        const execute = (receiver, context, done) => {
            writeFinished();
            const identity = { runner: "node:test", role: "setup", name: `[${hookName}] ${callback.name || "anonymous"}`,
                ...location, registrationOrdinal: invocation++ };
            const owner = scope ?? runnerExecutionScope(identity);
            const evidenceDirectory = process.env["SUPERCOV_EVIDENCE_DIR"];
            if (!scope) beginBufferedServerEvidence(owner);
            let emitted = false;
            const finish = error => {
                if (scope || emitted) return;
                emitted = true;
                writeRunnerEvidence(identity, error ? "failed" : "passed", owner, evidenceDirectory,
                    takeNodeAssertionPhases(owner), flushBufferedServerEvidence(owner, Boolean(evidenceDirectory)));
            };
            try {
                const result = withCoverageCarrier({ version: 1, scope: owner }, () =>
                    callback.length >= 2 ? callback.call(receiver, context, error => {
                        finish(error);
                        done?.(error ? restoreUserError(error) : undefined);
                    }) : callback.call(receiver, context));
                if (callback.length >= 2) return result;
                if (result && typeof result.then === "function")
                    return Promise.resolve(result).then(value => { finish(); return value; },
                        error => { finish(error); throw restoreUserError(error); });
                finish();
                return result;
            } catch (error) { finish(error); throw restoreUserError(error); }
        };
        const next = [...args];
        next[index] = callback.length >= 2
            ? function supercovNodeTestHookDoneCallback(context, done) { return execute(this, context, done); }
            : function supercovNodeTestHookCallback(context) { return execute(this, context); };
        return Reflect.apply(original, this, next);
    };
}
const test = wrappedRegistration(native.test);
// node:test hangs its whole API off `test` (test.mock, test.describe,
// test.expectFailure, test.getTestContext...), and `require("node:test")` is
// `test`. What the adapter does not wrap stays the runtime's own, read as Node
// has it: `mock`, `snapshot` and `assert` are made when one first asks.
const adapted = {
    test,
    it: wrappedRegistration(native.it),
    describe: wrappedSuite(native.describe),
    // Node 18 has no `suite`.
    suite: native.suite && wrappedSuite(native.suite),
    before: restoringHook(native.before, "before"),
    after: restoringHook(native.after, "after"),
    beforeEach: restoringHook(native.beforeEach, "beforeEach"),
    afterEach: restoringHook(native.afterEach, "afterEach"),
};
for (const property of Object.keys(native.test)) {
    if (property in test && !(property in adapted))
        continue;
    Object.defineProperty(test, property, property in adapted
        ? { configurable: true, enumerable: true, writable: true, value: adapted[property] }
        : Object.getOwnPropertyDescriptor(native.test, property));
}

module.exports = test;

},
"./nodeTestTopLevel.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// node:test counts a test file with no test() in it as a test of its own,
// passing or failing by what its top level asserts. What runs there is that
// test's. A file that names node:test keeps its top level counting for the
// run, as it always did.
const { readFileSync } = require("./processStart.cjs").files;
const { runnerExecutionScope, writeRunnerEvidence } = require("./runnerEvidence.cjs");
const { activateCoverageScope, beginBufferedServerEvidence, flushBufferedServerEvidence, takeNodeAssertionPhases, } = require("./runtime.mjs");

function sourceOf(file) {
    try {
        return readFileSync(file.startsWith("file:") ? new URL(file) : file, "utf8");
    }
    catch {
        return undefined;
    }
}

/**
 * `file` makes its first assertion outside any test: from here on, what runs
 * is the file's test. What ran before (loading its modules) counts for the
 * run, as in any file; a file that asserts nothing is no test. Returns what
 * is left to do when the process exits.
 */
function beginTopLevel(file) {
    const source = sourceOf(file);
    // A file that does not name node:test can register no test of its own.
    if (source === undefined || /\bnode:test\b|["']test["']/.test(source))
        return () => {};
    const identity = { runner: "node:test", file, name: "(top level)" };
    const scope = runnerExecutionScope(identity);
    beginBufferedServerEvidence(scope);
    activateCoverageScope(scope);
    return (code) => {
        const evidenceDirectory = process.env.SUPERCOV_EVIDENCE_DIR;
        writeRunnerEvidence(identity, code === 0 ? "passed" : "failed", scope, evidenceDirectory, takeNodeAssertionPhases(scope), flushBufferedServerEvidence(scope, Boolean(evidenceDirectory)));
    };
}

module.exports = { beginTopLevel };

},
"./nodeTypes.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// On Node 22 each isolated TypeScript test process would start the
// TypeScript compiler. Let the test runner do this once. Only the translation
// is shared. Each worker still loads, instruments and executes its own files.
const { createHash } = require("node:crypto");
const { lstatSync, mkdirSync, readFileSync, realpathSync, statSync, writeFileSync } = require("node:fs");
const Module = require("node:module");
const { resolve, sep } = require("node:path");
const { pathToFileURL } = require("node:url");
const { LOAD_HOOK, heldText, splitMap } = require("./moduleHooks.cjs");

const directory = process.env.SUPERCOV_COMPILE_CACHE;
const mode = process.features.typescript;
const digest = data => createHash("sha256").update(data).digest("hex");
const key = "SUPERCOV_NODE_TYPES";
const write = (prefix, data) => {
    const hash = digest(data);
    writeFileSync(resolve(directory, prefix + hash), data, { flag: "wx", mode: 0o600 });
    return hash;
};
const read = (prefix, hash) => {
    const data = readFileSync(resolve(directory, prefix + hash));
    return digest(data) === hash ? data : undefined;
};

// What Node makes of a file it transforms has a map where it reads maps.
const translates = () => mode === "strip" || process.sourceMapsEnabled;

function eligible() {
    // Later Node versions already reuse translations on warm runs. Leave
    // other loaders, native coverage, and explicit cache settings alone.
    if (!directory || process.platform === "win32" || !process.versions.node.startsWith("22.") ||
        !LOAD_HOOK || !translates() || (mode !== "strip" && mode !== "transform") ||
        process.permission || process.env.NODE_V8_COVERAGE || process.env.NODE_COMPILE_CACHE !== undefined ||
        process.env.NODE_DISABLE_COMPILE_CACHE || process.env.SUPERCOV_CONTAINER)
        return false;
    const options = (process.env.NODE_OPTIONS ?? "").split(/\s+/);
    const flags = [...process.execArgv, ...options];
    return !flags.some(flag => /^(?:--(?:experimental-)?loader|--experimental-test-coverage|-r|--watch)/.test(flag)) &&
        flags.filter(flag => flag.startsWith("--require")).length === 1 &&
        flags.filter(flag => flag.startsWith("--import")).length === 1;
}

// Only node/ travels between runs, under the workspace lock and size limit.
// Bind the checksum to the full input key so even a valid translation moved
// to another file falls back to Node. Keep the worker index run-local.
function translate(url, source, inputHash) {
    const id = digest(JSON.stringify([process.version, mode, url, inputHash]));
    const path = resolve(directory, "node", "typescript-" + id);
    try {
        const stat = lstatSync(path);
        if (stat.isFile() && stat.size <= 16 * 1024 * 1024) {
            const data = readFileSync(path, "utf8");
            const js = data.slice(64);
            if (digest(id + js) === data.slice(0, 64)) {
                if (process.env.SUPERCOV_PHASE_TIMING === "1")
                    console.error("[supercov] reused TypeScript", url);
                return js;
            }
        }
    }
    catch {
        // Cold cache or unreadable entry.
    }
    const js = Module.stripTypeScriptTypes(source.toString("utf8"), { mode, sourceUrl: url, sourceMap: mode === "transform" });
    try {
        writeFileSync(path, digest(id + js) + js, { flag: "wx", mode: 0o600 });
    }
    catch {
        // A concurrent compiler or a read-only cache cannot prevent sharing.
    }
    return js;
}

// As a worker loads a file: without its map, which it holds (moduleHooks.cjs),
// unless it has Node read maps, as one that transforms types does.
function asLoaded(source) {
    const file = mode === "strip" ? splitMap(source) : undefined;
    return file === undefined ? source : heldText(file);
}

// Use the frontend's file list as a hint only. Bound speculative work and
// leave unsupported syntax and unreadable files to Node at their actual load.
function prepare() {
    if (process.argv.length === 2 && /\.m?ts$/.test(process.argv[1]) && !/[?*{\[]/.test(process.argv[1]))
        return;
    const root = resolve(__dirname, "../..");
    // Missing where they are too few or too many for this.
    const files = JSON.parse(readFileSync(resolve(__dirname, "typescript-sources.json"), "utf8"));
    mkdirSync(directory, { recursive: true });
    let remaining = 4 * 1024 * 1024;
    const translations = [];
    for (const file of files) {
        try {
            const path = resolve(root, file);
            if (!path.startsWith(root + sep) || realpathSync(path) !== path)
                continue;
            const stat = statSync(path);
            if (!stat.isFile() || stat.size > remaining)
                continue;
            remaining -= stat.size;
            const url = pathToFileURL(path).href;
            const source = asLoaded(readFileSync(path));
            const inputHash = digest(source);
            const js = translate(url, source, inputHash);
            translations.push([url, [inputHash, write("translated-", js)]]);
        }
        catch {
            // The test may never load this file.
        }
    }
    if (!translations.length)
        return;
    const data = JSON.stringify([process.version, mode, translations]);
    return key + "=" + write("types-", data);
}

let prepared;
exports.forWorker = function (options) {
    if (prepared === undefined) {
        prepared = null;
        try {
            if (eligible())
                prepared = prepare() ?? null;
        }
        catch {
            // A missing list or unavailable scratch directory is a miss.
        }
    }
    if (prepared)
        options.envPairs.push(prepared);
};

exports.reader = function () {
    const hash = process.env[key];
    delete process.env[key];
    if (!eligible() || !process.env.NODE_TEST_CONTEXT || !/^[a-f0-9]{64}$/.test(hash))
        return;
    try {
        // The coordinator passes the digest of the small index. Read and
        // authenticate only the translations this worker actually needs.
        const data = read("types-", hash);
        if (!data)
            return;
        const [version, compiledMode, entries] = JSON.parse(data);
        if (version !== process.version || compiledMode !== mode)
            return;
        const translations = new Map(entries);
        return (url, input) => {
            const pair = translations.get(url);
            if (!pair || input.source == null || !translates())
                return input;
            let source;
            try {
                if (digest(input.source) !== pair[0])
                    return input;
                source = read("translated-", pair[1]);
            }
            catch {
                return input;
            }
            if (!source)
                return input;
            if (process.env.SUPERCOV_PHASE_TIMING === "1")
                console.error("[supercov] shared TypeScript", url);
            return { ...input, format: "module", source };
        };
    }
    catch {
        // Fall through to Node's native translator.
    }
};

},
"./playwrightEntry.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// Playwright's command, and what a CommonJS file of a Playwright process gets
// for Playwright's own `test`. An ES module gets it in the module hooks.
const { modules } = require("./processStart.cjs");
const { takeOperands } = require("./runnerEntry.cjs");
const projectRoot = process.env.SUPERCOV_PROJECT_ROOT?.replaceAll("\\", "/").replace(/\/$/, "");

/** Point Playwright's command at the run's generated config. */
async function useGeneratedPlaywrightConfig(generatedPlaywrightConfig) {
    const operands = takeOperands();
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (argument === "--config" || argument === "-c") {
            process.argv.splice(index, process.argv[index + 1] ? 2 : 1);
            index -= 1;
        }
        else if (argument?.startsWith("--config=")) {
            process.argv.splice(index, 1);
            index -= 1;
        }
    }
    process.argv.push("--config", generatedPlaywrightConfig, ...operands);
    // A strong pass spreads its serial spec files over every invocation of
    // Playwright that names spec files (playwrightStrong.mjs).
    if (process.env.SUPERCOV_STRONG_PLAN) {
        const strong = await modules.import("./playwrightStrong.mjs");
        const spread = strong.spreadSerialFiles(process.argv, projectRoot ?? process.cwd());
        if (spread.length)
            console.log(`[supercov] strong pass: ${spread.length} spec file(s) with a serial describe run in this invocation too, each taking its own mutants of them: ${spread.join(", ")}`);
    }
}

/** The name a file asks for Playwright by, and what one gets for it: nothing, for Playwright's own. */
async function playwrightWrapper() {
    const target = process.env.SUPERCOV_PLAYWRIGHT_MODULE ?? "@playwright/test";
    const originalPlaywrightConfig = process.env.SUPERCOV_ORIGINAL_PLAYWRIGHT_CONFIG
        ?.replaceAll("\\", "/");
    const wrapper = await modules.import("./playwright.mjs");
    // A spec transpiled from `import test from "@playwright/test"` reads the
    // module's `default` when it says it is an ES module, and the module
    // itself otherwise: the wrapper's namespace says nothing and is no
    // function, and a Next.js app's spec failed with `(0 , _test.default) is not
    // a function`. Its exports, marked as an ES module's, with `test` itself
    // as the default. Not a function that calls `test` (Playwright names a
    // test by where it was declared, read from the stack, and an extra frame
    // moved it), nor the exports assigned onto the wrapper's `test` (its
    // fixtures then differed between the runner and a worker).
    const commonjsWrapper = { ...wrapper, __esModule: true, default: wrapper.test };
    // A dependency that registers tests or builds a `test` of its own, as
    // moduleHooks.cjs tells it for an ES module.
    const fromDependency = (parentFile) => target === "@playwright/test" &&
        parentFile.includes("/node_modules/") && !parentFile.includes("/.supercov/node_modules/") &&
        !/\/node_modules\/(?:@playwright\/[^/]+|playwright|playwright-core)\//.test(parentFile);
    const generatedRoot = projectRoot ? `${projectRoot}/.supercov/` : undefined;
    return {
        target,
        forFile(parent) {
            const parentFile = parent?.filename?.replaceAll("\\", "/");
            const belongsToProject = Boolean(parentFile) &&
                (!parentFile.includes("/node_modules/") || fromDependency(parentFile)) &&
                parentFile !== originalPlaywrightConfig &&
                (!generatedRoot || !parentFile.startsWith(generatedRoot)) &&
                (fromDependency(parentFile) || (projectRoot
                    ? parentFile.startsWith(`${projectRoot}/`)
                    : parentFile.includes("/tests/")));
            return belongsToProject ? commonjsWrapper : undefined;
        },
    };
}

module.exports = { playwrightWrapper, useGeneratedPlaywrightConfig };

},
"./processStart.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// What every Node process of a measured command begins with. Its two preloads
// share this file with each file they load: v8CoverageHook.cjs (`--require`)
// and register.mjs (`--import`).
//
// A test suite can start hundreds of processes that work for a few
// milliseconds each, so a process loads only what it comes to use:
// - one of Supercov's own files when something first needs it (`part`);
// - a built-in module that Supercov changes when the program first asks for
//   it (`onBuiltin`).
const { Buffer } = require("node:buffer");
const Module = require("node:module");
const fs = require("node:fs");
const { basename, dirname, relative: relativePath, resolve, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");

// Node's functions as they are before the program runs. A test may put its
// own in their place, and what Supercov reads and writes goes past those.
const { appendFileSync, chmodSync, closeSync, existsSync, fsyncSync, mkdirSync, openSync, readFileSync, realpathSync, renameSync, rmSync, statSync, writeFileSync, } = fs;
const files = { appendFileSync, chmodSync, closeSync, existsSync, fsyncSync, mkdirSync, openSync, readFileSync, realpathSync, renameSync, rmSync, statSync, writeFileSync };
const { random } = Math;
const { hrtime, getBuiltinModule: nodeBuiltin } = process;
const { _load: load, registerHooks } = Module;
const { _compile: compile } = Module.prototype;

/** A built-in module as Node gives it, past what the program put before it. */
const builtin = typeof nodeBuiltin === "function"
    ? (id) => Reflect.apply(nodeBuiltin, process, [id])
    : (id) => Reflect.apply(load, Module, [id, undefined, false]);

// ---- Supercov's own files -------------------------------------------------

// The third argument names the format from Node 22.7 on, and is a flag for
// something else in versions before it.
const [major, minor] = process.versions.node.split(".").map(Number);
const FORMAT = major > 22 || (major === 22 && minor >= 7) ? ["commonjs"] : [];
const parts = new Map();
const RUNTIME = "./runtime.mjs";
// The files as functions of one script whose code is kept (v8CoverageHook.cjs).
const { own } = module;
/**
 * One of the files beside this one, loaded once, past every hook of the
 * program's: a resolver, a `require` or a `fs` it replaced. Node's own module
 * cache has it too, so an `import` or `require` of the file gives this one.
 *
 * The runtime is an ES module, for browsers and for the contexts Vitest loads
 * it into. Here its exports become CommonJS ones as it is read: each ES
 * module costs a process several times what a CommonJS one does.
 */
function part(name) {
    let module = parts.get(name);
    if (module === undefined) {
        const file = __dirname + sep + name.slice(2);
        // The hook and this file came by Node's own `require`.
        module = name === RUNTIME ? undefined : Module._cache[file];
        if (module === undefined) {
            module = new Module(file);
            module.filename = file;
            module.paths = [];
            module.require = requirePart;
            const compiled = own?.files[name];
            let text;
            if (compiled === undefined) {
                text = readFileSync(file, "utf8");
                if (name === RUNTIME)
                    text = asCommonJs(text);
            }
            if (name === RUNTIME)
                module.instance = own?.instance;
            else
                Module._cache[file] = module;
            parts.set(name, module);
            try {
                if (compiled === undefined)
                    Reflect.apply(compile, module, [text, file, ...FORMAT]);
                else
                    Reflect.apply(compiled, module.exports, [module.exports, requirePart, module, file, __dirname]);
            }
            catch (error) {
                parts.delete(name);
                delete Module._cache[file];
                throw error;
            }
            module.loaded = true;
            if (name === RUNTIME)
                own?.keepAtExit();
        }
        else
            parts.set(name, module);
    }
    return module.exports;
}
function requirePart(id) {
    return id.startsWith("./") ? part(id) : builtin(id);
}
function asCommonJs(text) {
    const at = text.lastIndexOf("\nexport {");
    return `"use strict";${text.slice(0, at)}\nmodule.exports = {${text.slice(at + "\nexport {".length)}`;
}
// Node gives `import()` to the files it loads itself, and register.mjs, which
// is one, lends its own: Supercov's ES modules, by their names here.
const modules = { import: undefined };
/** The runtime, where Node had to load it as the ES module it is. */
function setRuntime(exports) {
    parts.set(RUNTIME, { exports });
}
/** Puts the runtime where instrumented code and the runners' adapters find it. */
function installRuntime() {
    globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= part(RUNTIME);
    process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
}

let measured;
/** The files of the copy that Supercov rewrote, by path from its root. */
function measuredFiles() {
    if (measured === undefined) {
        try {
            measured = new Set(JSON.parse(readFileSync(`${__dirname}${sep}authored-sources.json`, "utf8")));
        }
        catch {
            measured = new Set();
        }
    }
    return measured;
}

// ---- The copies' source maps ----------------------------------------------

/**
 * The source maps this process holds back (moduleHooks.cjs): a file's code
 * and its map, by the name a stack's frames have for the file. With them, the
 * `fs.readFileSync` that reads a module as Node's own does, and whether the
 * program has module hooks that Supercov's load a file by.
 */
const maps = { holding: false, held: new Map(), readFileSync, hooked: false };
const paths = new Map();
/** The path of a file that is named by its URL or its path; undefined for what is neither. */
function pathOf(name) {
    if (typeof name !== "string" || !name.startsWith("file:"))
        return /^(?:[\\/]|[A-Za-z]:[\\/])/.test(name) ? name : undefined;
    if (!paths.has(name)) {
        let path;
        try {
            path = fileURLToPath(name);
        }
        catch {
            // A URL that names no file.
        }
        paths.set(name, path);
    }
    return paths.get(name);
}
/** What is held of the file a frame names: that of an ES module by its URL, or by its path where it was required. */
function heldFile(name) {
    return maps.held.get(name) ?? (maps.held.size > 0 && typeof name === "string" && name.startsWith("file:") ? maps.held.get(pathOf(name)) : undefined);
}
/** Whether a held file is one Supercov measures: in a test file it only wraps assertions. */
const isMeasured = (file) => file.measured ??= file.code.includes("mcdcBegin");

const asSites = (_error, sites) => sites;
/**
 * The frames above the function `above`, as V8 has them and past what formats
 * a stack, which costs several times as much. Undefined where a program keeps
 * them from being read.
 */
function callSites(above, limit) {
    const { stackTraceLimit } = Error;
    // Supercov's own formatter hands them over when asked.
    const own = maps.stack !== undefined && Error.prepareStackTrace === maps.stack;
    const prepare = own ? undefined : Reflect.getOwnPropertyDescriptor(Error, "prepareStackTrace");
    Reflect.set(Error, "stackTraceLimit", limit);
    if (own)
        maps.asSites = true;
    else
        Reflect.defineProperty(Error, "prepareStackTrace", { configurable: true, enumerable: false, writable: true, value: asSites });
    try {
        const holder = {};
        Error.captureStackTrace(holder, above);
        return Array.isArray(holder.stack) ? holder.stack : undefined;
    }
    catch {
        return undefined;
    }
    finally {
        Reflect.set(Error, "stackTraceLimit", stackTraceLimit);
        if (own)
            maps.asSites = false;
        else if (prepare)
            Reflect.defineProperty(Error, "prepareStackTrace", prepare);
        else
            Reflect.deleteProperty(Error, "prepareStackTrace");
    }
}

// ---- Built-in modules -----------------------------------------------------

// What Supercov changes in a built-in module, until the program asks for it:
// `child_process` alone brings 37 of Node's own modules, and most processes
// start no other.
const changes = new Map();
const named = (id) => (id.startsWith("node:") ? id.slice(5) : id);
/**
 * Changes a built-in module before the program first sees it. One that is
 * loaded, by Node itself or by a preload before this one, is changed now.
 */
function onBuiltin(name, change) {
    if (process.moduleLoadList?.includes(`NativeModule ${name}`) ?? true) {
        change(builtin(name));
        Module.syncBuiltinESMExports();
        return;
    }
    const waiting = changes.get(name);
    if (waiting)
        waiting.push(change);
    else
        changes.set(name, [change]);
}
/** The program asks for a module: it is changed first. */
function askBuiltin(id) {
    if (changes.size === 0)
        return;
    const name = named(id);
    // These take `child_process`'s functions as they load.
    if (name === "cluster" || name === "test")
        askBuiltin("child_process");
    const waiting = changes.get(name);
    if (waiting === undefined)
        return;
    changes.delete(name);
    const module = builtin(name);
    for (const change of waiting)
        change(module);
}
/** Every change, now: where Node tells this thread of no `import`. */
function askEveryBuiltin() {
    for (const name of [...changes.keys()])
        askBuiltin(name);
    Module.syncBuiltinESMExports();
}
// `require` and `process.getBuiltinModule` ask for a module here, `import` in
// the resolve hook register.mjs has.
function supercovStartLoad(request, parent, isMain, options = undefined) {
    if (typeof request === "string")
        askBuiltin(request);
    return Reflect.apply(load, this, [request, parent, isMain, options]);
}
/** The `Module._load` for register.mjs to wrap: the program's, if it has one. */
function programLoad() {
    return Module._load === supercovStartLoad ? load : Module._load;
}
const ON_BUILTIN = Symbol.for("supercov.onBuiltin");
let ofNpm = false;
/** Whether this process is npm or npx itself (v8CoverageHook.cjs). */
const isNpm = () => ofNpm;
let started = false;
/** Once in a process, by whichever preload is first. */
function start(npm) {
    // Another preload can turn maps on for a tool of its own: Node makes this
    // anew each time. One that ran before this may have.
    if (process._preload_modules?.[0]?.endsWith("v8CoverageHook.cjs"))
        maps.support = Module.getSourceMapsSupport?.();
    if (started)
        return;
    started = true;
    ofNpm = npm === true;
    Module._load = supercovStartLoad;
    // Hooks registered before Supercov's are called by them, and those of a
    // thread of their own by all others.
    for (const name of ["register", "registerHooks"]) {
        const native = Module[name];
        if (typeof native === "function")
            Module[name] = {
                [name](...args) {
                    maps.hooked = true;
                    return Reflect.apply(native, this, args);
                },
            }[name];
    }
    if (typeof nodeBuiltin === "function")
        process.getBuiltinModule = function getBuiltinModule(id) {
            if (typeof id === "string") {
                askBuiltin(id);
                if (maps.holding && named(id).startsWith("assert"))
                    part("./moduleHooks.cjs").release(true);
            }
            return Reflect.apply(nodeBuiltin, this, [id]);
        };
    else
        // The runtime asks for Node's own modules by it, or by this.
        Object.defineProperty(process, Symbol.for("supercov.builtin"), { value: builtin, configurable: true });
    // For the files that Node loads as ES modules, by their directory, and for
    // the runtime, which also runs where there is no such file.
    Object.defineProperty(process, Symbol.for(`supercov ${pathToFileURL(__dirname + sep).href}`), { value: module.exports, configurable: true });
    process[ON_BUILTIN] ?? Object.defineProperty(process, ON_BUILTIN, { value: onBuiltin, configurable: true });
}

// ---- What a process writes ------------------------------------------------

// Every process of a command loads this file, and Node's cryptography takes
// about three milliseconds to load, so a process that needs none has none.
// The functions are kept as they are when first asked for.
let crypto;
function ownCrypto() {
    if (!crypto) {
        const { createHash, randomBytes, randomUUID } = builtin("node:crypto");
        crypto = { createHash, randomBytes, randomUUID };
    }
    return crypto;
}
/**
 * What tells this process from others of its pid: randomness and the time.
 * V8 seeds each process's `Math.random` from the system. Clones of one
 * process, restored from a snapshot of a remote guest, share that state: a
 * guest, and a writer that met a `clone`, ask the system itself. Every token is
 * as long as any other, so what names one is too.
 */
function instanceToken(clone = false) {
    const drawn = clone || process.env.SUPERCOV_EXECUTION_LOG_SHARD
        ? ownCrypto().randomBytes(3).toString("hex")
        : Math.floor(random() * 16777216).toString(16).padStart(6, "0");
    return `${drawn}${hrtime.bigint().toString(36).slice(-5)}`;
}
let cachedProcessInstanceToken;
function processInstanceToken() {
    return cachedProcessInstanceToken ??= instanceToken();
}
// In a container Supercov's `docker` launcher mounts the run's directory
// into, its user (root) owns what it creates there; a directory made with
// the usual mask would keep the run, outside, from removing what goes in it.
function makeDirectory(directory) {
    if (process.env.SUPERCOV_CONTAINER !== "1")
        return mkdirSync(directory, { recursive: true });
    const previous = process.umask(0);
    try {
        return mkdirSync(directory, { recursive: true, mode: 0o777 });
    }
    finally {
        process.umask(previous);
    }
}
// And a file made there is readable by every user, whatever the process's
// mask: a container's root wrote evidence only it could read, and the run,
// as another user, recorded nothing ("Permission denied", 4.24.1).
const inContainer = () => process.env.SUPERCOV_CONTAINER === "1";
const fileMode = () => (inContainer() ? 0o666 : 0o600);
function openToAll(path) {
    if (!inContainer())
        return;
    try {
        chmodSync(path, 0o666);
    }
    catch {
        // Left as the mask made it: the run says what it could not read.
    }
}
/** Append a complete local record; process exit closes it before publication. */
function appendJsonLineSync(path, data) {
    const opening = inContainer() && !existsSync(path);
    const line = data.endsWith("\n") ? data : `${data}\n`;
    try {
        appendFileSync(path, line, { mode: fileMode() });
    }
    catch (error) {
        // Its directory is mostly there: the first to write makes it.
        if (error.code !== "ENOENT")
            throw error;
        makeDirectory(dirname(path));
        appendFileSync(path, line, { mode: fileMode() });
    }
    if (opening)
        openToAll(path);
}
// The processes of one host each add their lines to one file: a line is one
// write, and the system puts it after what the file holds then. A guest or a
// container writes through a mount, which need not promise that, and clones
// of one guest share even a pid: there each process has a file of its own.
const sharesFiles = () => process.env.SUPERCOV_EXECUTION_LOG_SHARD === undefined && !inContainer();
let lastFile = {};
/** A test file as its records name it: from the working directory. */
function localFile(file) {
    if (!file)
        return undefined;
    // A process mostly names one file, for each of its tests.
    const directory = process.cwd();
    if (file !== lastFile.file || directory !== lastFile.directory) {
        const absolute = file.startsWith("file:") ? fileURLToPath(file) : file;
        lastFile = { file, directory, local: relativePath(directory, absolute).split(sep).join("/") };
    }
    return lastFile.local;
}
// A node:test child owns one test file. Its lifetime includes loading and
// the time after the last test while teardown or open handles keep it alive.
const nodeTestEntry = Symbol.for("supercov.nodeTestEntry");
function writeNodeTestProcessTime(file, durationMs, writer) {
    const background = writer && file === process[nodeTestEntry] ? basename(writer) : undefined;
    const name = `${process.pid}-${processInstanceToken()}`;
    const path = resolve(process.env.SUPERCOV_EVIDENCE_DIR, sharesFiles() ? "node-test-processes.jsonl" : `node-test-process-${name}.jsonl`);
    // The worker its tests' records name (runnerEvidence.cjs).
    appendJsonLineSync(path, JSON.stringify({ worker: `node:test-${name}`, file: localFile(file), durationMs: Math.ceil(durationMs), background }));
}

// Playwright 1.59 writes each file it compiles into its cache in place and
// reads it back unchecked: a process that read one while another wrote it
// ran an empty module -- a config of no `default` failed at "Cannot add
// property metadata, object is not extensible", a test file at "does not
// provide an export named". The cache a run gives it starts empty and is
// shared by every Playwright of the run, the containers a sealed suite execs
// into among them, so every first compile raced; there each file is written
// whole, or is not there yet and is compiled again. A file written beside the
// cache's folders, not in one, is never taken for an old entry and removed.
//
// Nor is an entry removed. Before it writes one, Playwright removes every
// cached file of that source, the entry another process has just written
// for the same content among them, and a process that had read that entry's
// code reads its source map only when a test is declared: in between, the
// map was gone, the test was placed by the compiled file's lines, and a
// `file:line` filter found no tests -- one test of a file, now and then, in
// a sealed suite whose containers start Playwright side by side. An entry is
// named by its source's content, so an old one is never read for new
// content; the cache is the run's own and goes with it.
//
// Playwright compiles in two threads: the config and CommonJS files in the
// process's own, ES modules in the thread its loader hooks run in, which has
// its own `fs` and does not run `--import`. Each calls this. The partial
// file's name is unique to the write: a process ID repeats across containers
// and both threads of one process count from zero.
let cacheWritesWhole = false;
function writePlaywrightCacheWhole() {
    const transformCache = process.env.PWTEST_CACHE_DIR;
    if (!transformCache || cacheWritesWhole)
        return;
    cacheWritesWhole = true;
    const cacheFolder = resolve(transformCache) + sep;
    const inCache = (file) => typeof file === "string" && resolve(file).startsWith(cacheFolder);
    const writeFileSync = fs.writeFileSync;
    const rmSync = fs.rmSync;
    fs.rmSync = function (file, ...rest) {
        if (inCache(file) && !basename(file).startsWith(".writing-"))
            return;
        return rmSync.call(this, file, ...rest);
    };
    fs.writeFileSync = function (file, ...rest) {
        if (!inCache(file))
            return writeFileSync.call(this, file, ...rest);
        const partial = resolve(transformCache, `.writing-${process.pid}-${builtin("node:worker_threads").threadId}-${ownCrypto().randomUUID()}`);
        try {
            writeFileSync.call(this, partial, ...rest);
            fs.renameSync(partial, file);
        }
        finally {
            rmSync(partial, { force: true });
        }
    };
    Module.syncBuiltinESMExports();
}

// A pid is not an identity: pool VMs restored from one snapshot run clones
// of this very process with the same pid, and their appends to one file over
// a shared mount tear each other's lines. The log a guest's process has of
// its own is named by a token, and an append that finds the file a different
// size than this writer left it has met a clone and rotates to a fresh file.
// The token mixes time in as well as randomness because clones may also
// share their entropy state.
let executionLog;
function executionLogPath(configured) {
    const named = (suffix) => `${configured.replace(/\.jsonl$/, "")}.${suffix}.jsonl`;
    const shard = (process.env["SUPERCOV_EXECUTION_LOG_SHARD"] ?? "host").replace(/[^A-Za-z0-9_.-]/g, "_");
    if (sharesFiles())
        return named(shard);
    const own = (token) => named(`${shard}.${process.pid}-${token}`);
    executionLog ??= { token: instanceToken(), path: undefined, size: 0 };
    const path = own(executionLog.token);
    if (executionLog.path !== path)
        return path;
    let currentSize = 0;
    try {
        currentSize = statSync(path).size;
    }
    catch {
        currentSize = 0;
    }
    if (currentSize === executionLog.size)
        return path;
    executionLog = { token: instanceToken(true), path: undefined, size: 0 };
    return own(executionLog.token);
}
/** Append one event to the run's execution log. */
function recordExecution(value) {
    const configuredPath = process.env["SUPERCOV_EXECUTION_LOG"];
    if (true)
        return;
    try {
        const path = executionLogPath(configuredPath);
        const line = JSON.stringify({
            // As a number: the first date a process writes out has V8 read
            // the machine's time zone, half a millisecond of each process.
            at: String(Date.now()),
            pid: process.pid,
            ppid: process.ppid,
            ...value,
        });
        appendJsonLineSync(path, line);
        if (executionLog)
            executionLog = { token: executionLog.token, path, size: executionLog.size + Buffer.byteLength(line) + 1 };
    }
    catch {
        // Process tracing is diagnostic and must never change test behavior.
    }
}
function safeArgument(value) {
    if (value.length <= 160 && !value.includes("\n") && !value.includes("\r"))
        return value;
    return {
        bytes: Buffer.byteLength(value),
        sha256: part("./atomic.cjs").sha256Hex(value),
    };
}
function commandSummary(argv) {
    return {
        executable: argv[0] ? safeArgument(argv[0]) : undefined,
        arguments: argv.slice(1, 9).map(safeArgument),
        argumentCount: Math.max(0, argv.length - 1),
    };
}

module.exports = {
    appendJsonLineSync,
    askBuiltin,
    askEveryBuiltin,
    builtin,
    callSites,
    commandSummary,
    compile,
    fileMode,
    files,
    heldFile,
    installRuntime,
    instanceToken,
    isMeasured,
    isNpm,
    localFile,
    makeDirectory,
    maps,
    measuredFiles,
    modules,
    onBuiltin,
    openToAll,
    own,
    ownCrypto,
    part,
    pathOf,
    processInstanceToken,
    programLoad,
    recordExecution,
    registerHooks,
    relativePath,
    safeArgument,
    setRuntime,
    start,
    writeNodeTestProcessTime,
    writePlaywrightCacheWhole,
};

},
"./provenance.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// The words of a path that say what kind of tests are in it.
const KINDS = new Map(Object.entries({
    unit: "unit",
    component: "component",
    components: "component",
    ct: "component",
    integration: "integration",
    int: "integration",
    e2e: "e2e",
    "end-to-end": "e2e",
    offline: "e2e",
    online: "e2e",
}));
const KIND_WORDS = /(?:^|[/_.-])(unit|components?|ct|integration|int|e2e|end-to-end|offline|online)(?=[/_.-]|$)/gi;
// A path with none of these has no such word, and most have none. Each process
// that runs tests asks of its file, and makes its patterns anew.
const HINTS = ["unit", "comp", "ct", "int", "e2e", "end", "line"];
// A runner that can only drive the whole system through its external interface
// is evidence, not a guess. Nothing else here is: a token in a filename is a
// convention someone may not have followed.
const STRONG_RUNNER_KINDS = { playwright: "e2e" };
// The most specific token in a segment wins, not the first one this list
// happens to hold. `checkout-integration-e2e` is an e2e spec whose name notes
// what it integrates; ordering by array position called it an integration.
function segmentKind(segment) {
    const lower = segment?.toLowerCase() ?? "";
    if (!HINTS.some((hint) => lower.includes(hint)))
        return undefined;
    // gatewayE2e.test.ts and responseIntegration.test.ts are conventional
    // camel-case paths too. Do not infer kinds from test titles or API usage.
    const words = segment.replace(/([a-z0-9])([A-Z])/g, "$1-$2");
    // Each kind is where its first word is.
    const found = new Set();
    for (const [, word] of words.matchAll(KIND_WORDS))
        found.add(KINDS.get(word.toLowerCase()));
    return [...found].at(-1);
}
function classifiedKind(value) {
    if (!value)
        return undefined;
    return segmentKind(value);
}
// A directory is a deliberate choice about where a suite lives; a filename is
// often just a description of the thing under test. Read directories from the
// deepest inwards, so the nearest enclosing suite wins.
function directoryKind(file) {
    if (!file)
        return undefined;
    const segments = file.split(/[/\\]/).slice(0, -1);
    for (let index = segments.length - 1; index >= 0; index -= 1) {
        const kind = segmentKind(segments[index]);
        if (kind)
            return kind;
    }
    return undefined;
}
function basenameKind(file) {
    if (!file)
        return undefined;
    return segmentKind(file.split(/[/\\]/).pop());
}
// A tag naming a test level says what the test is, as an explicit kind does.
const KIND_TAGS = new Set(["unit", "component", "integration", "e2e"]);
// `@word` in a title is a tag, as Playwright reads one: `checkout @e2e`. Made
// for the first title with an `@`: its classes of letters take V8 a while.
let titleTag;
const titleTags = () => titleTag ??= /(?:^|\s)@([\p{L}\p{N}_][\p{L}\p{N}_:./-]*)/gu;
// The tags a test carries: those its runner names, then any `@word` in its
// titles, without the `@`, each once. Only text the runner already handed
// over is read, so a run costs what it did.
function testTags(named, titles) {
    const tags = [];
    const add = (value) => {
        const tag = String(value).trim().replace(/^@/, "");
        if (tag && !tags.includes(tag))
            tags.push(tag);
    };
    for (const tag of Array.isArray(named) ? named : [])
        add(tag);
    for (const title of Array.isArray(titles) ? titles : []) {
        if (typeof title !== "string" || !title.includes("@"))
            continue;
        for (const match of title.matchAll(titleTags()))
            add(match[1]);
    }
    return tags;
}
// The spec file a Playwright test is in: the one the runner loaded, not the
// one that called `test(...)`, which is another where a library or a helper of
// the project's registers tests. A test case (the runner's) or a test info.
function specFile(test) {
    return test._requireFile || test.file || test.location?.file;
}
function inferTestProvenance({ runner, file, project, explicitKind, tags, }) {
    const carried = tags ?? [];
    const kindTag = explicitKind?.trim()
        ? undefined
        : carried.find((tag) => KIND_TAGS.has(tag.toLowerCase()));
    const provenance = kindTag
        ? {
            runner,
            kind: kindTag.toLowerCase(),
            ...(project ? { project } : {}),
            source: "tag",
        }
        : inferredProvenance({ runner, file, project, explicitKind });
    return carried.length > 0 ? { ...provenance, tags: carried } : provenance;
}
// Told of one test after another of a file.
let last;
function inferredProvenance(test) {
    if (last === undefined || ["runner", "file", "project", "explicitKind"].some((name) => test[name] !== last.test[name]))
        last = { test, provenance: provenanceOf(test) };
    return last.provenance;
}
function provenanceOf({ runner, file, project, explicitKind, }) {
    if (explicitKind?.trim()) {
        return {
            runner,
            kind: explicitKind.trim().toLowerCase(),
            ...(project ? { project } : {}),
            source: "explicit",
        };
    }
    const projectKind = classifiedKind(project);
    if (projectKind) {
        return {
            runner,
            kind: projectKind,
            ...(project ? { project } : {}),
            source: "project",
        };
    }
    // A directory outranks the runner: putting a Playwright spec under
    // `tests/integration/` is a statement about that suite.
    const directory = directoryKind(file);
    if (directory) {
        return {
            runner,
            kind: directory,
            ...(project ? { project } : {}),
            source: "path",
        };
    }
    // A filename token does not. `storefront-empire-integration.spec.ts` drove
    // a real browser; reading `integration` out of its name reported 102 lines
    // as untouched by E2E while a browser had rendered them. The runner knows
    // better than the filename here, so it is asked first.
    const strong = STRONG_RUNNER_KINDS[runner];
    if (strong) {
        return {
            runner,
            kind: strong,
            ...(project ? { project } : {}),
            source: "runner-default",
        };
    }
    const basename = basenameKind(file);
    if (basename) {
        return {
            runner,
            kind: basename,
            ...(project ? { project } : {}),
            source: "path",
        };
    }
    const defaultKind = runner === "vitest" || runner === "jest" || runner === "node:test" || runner === "bun:test" || runner === "mocha" || runner === "ava" || runner === "tap"
        ? "unit"
        : "unknown";
    return {
        runner,
        kind: defaultKind,
        ...(project ? { project } : {}),
        source: defaultKind === "unknown" ? "unknown" : "runner-default",
    };
}

module.exports = { inferTestProvenance, specFile, testTags };

},
"./runnerEntry.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// A runner started by its own entry point -- Vitest, Mocha, an AVA worker, a
// tap child -- is adapted as it starts: Vitest takes the run's generated
// config, the others' runners are patched before they load. Without it every
// probe a test reaches is counted as background. Node runs this from
// register.mjs before the CLI parses argv; Bun loads no Node preload, so its
// adapter does instead.
const { dirname, resolve } = require("node:path");
const { files, installRuntime, modules } = require("./processStart.cjs");
const { readFileSync, realpathSync } = files;

/**
 * Take the command line's `--` and what follows off it, and return them: no
 * runner reads an option there, so the run's own go before it. `pnpm run test
 * -- <file>` hands its `--` on to the runner.
 */
function takeOperands() {
    const at = process.argv.indexOf("--", 2);
    return at < 0 ? [] : process.argv.splice(at);
}

/** Point a Vitest process at the run's generated config. */
function useGeneratedVitestConfig(entrypoint) {
    const generatedVitestConfig = process.env.SUPERCOV_GENERATED_VITEST_CONFIG;
    if (!generatedVitestConfig || !/\/vitest(?:\.m?js)?$/.test(entrypoint))
        return;
    // Worker processes inherit this marker. In particular, do not eagerly load
    // Playwright's expect implementation in a Vitest worker: both runners use
    // the Jest matcher registry symbol and intentionally cannot coexist there.
    process.env.SUPERCOV_INSIDE_VITEST = "1";
    const operands = takeOperands();
    let originalConfig;
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (argument === "--config" || argument === "-c") {
            const configured = process.argv[index + 1];
            const resolvedConfig = configured
                ? resolve(process.cwd(), configured)
                : undefined;
            if (resolvedConfig && resolvedConfig !== resolve(generatedVitestConfig)) {
                originalConfig = resolvedConfig;
            }
            process.argv.splice(index, configured ? 2 : 1);
            index -= 1;
        }
        else if (argument?.startsWith("--config=")) {
            const resolvedConfig = resolve(process.cwd(), argument.slice("--config=".length));
            if (resolvedConfig !== resolve(generatedVitestConfig)) {
                originalConfig = resolvedConfig;
            }
            process.argv.splice(index, 1);
            index -= 1;
        }
        else if (/^--config(?:L|-l)oader(?:=|$)/.test(argument ?? "")) {
            // The generated config loads the project's own by it too.
            process.__SUPERCOV_VITEST_CONFIG_LOADER__ = argument.split("=")[1] ?? process.argv[index + 1];
        }
    }
    // Thresholds on the command line override the configuration's, which the
    // generated config leaves out (coverageTools.cjs says why). Vitest 0.x
    // took them directly under --coverage.
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (!/^--coverage\.(?:thresholds(?:\.[^=]+)?|lines|functions|branches|statements|perFile|100|thresholdAutoUpdate)(?:=|$)/.test(argument))
            continue;
        const valued = !argument.includes("=") && /^(?:\d+(?:\.\d+)?|true|false)$/.test(process.argv[index + 1] ?? "");
        process.argv.splice(index, valued ? 2 : 1);
        index -= 1;
        require("./coverageTools.cjs").noteSkippedCoverageThresholds("Vitest");
    }
    if (originalConfig) {
        process.env.SUPERCOV_ORIGINAL_VITEST_CONFIG = originalConfig;
    }
    process.argv.push("--config", generatedVitestConfig);
    // A strong pass's job runs one test file: Vitest's file filter keeps it
    // from collecting the others (its adapter would skip their tests).
    const job = process.env.SUPERCOV_STRONG_JOB;
    if (job) {
        try {
            process.argv.push(...Object.keys(JSON.parse(readFileSync(job, "utf8")).files ?? {}));
        }
        catch {
            // Without its job the adapter runs every test.
        }
    }
    process.argv.push(...operands);
    if (process.env.SUPERCOV_DEBUG === "1") {
        console.error("[supercov] Vitest argv configured", {
            entrypoint,
            originalConfig,
            generatedVitestConfig,
            argv: process.argv.slice(2),
        });
    }
}

// Type narrowing can depend on the exact shape of a condition or of an
// assignment. Even a switch whose inactive arms are `never` can change
// inferred types in other files. The measured build checks the project's
// code. The switched build only needs to emit the program the tests run.
function emitSwitchedTypeScript(entrypoint) {
    if (process.env.SUPERCOV_STRONG !== "1" || !/(?:^|\/)_?tsc(?:\.[cm]?js)?$/.test(entrypoint))
        return;
    if (process.argv.slice(2).some((arg) => /^--nocheck(?:=|$)/i.test(arg)))
        return;
    let metadata;
    try {
        const compiler = realpathSync(entrypoint).replaceAll("\\", "/");
        if (!/\/(?:bin\/tsc|lib\/_?tsc\.js)$/.test(compiler))
            return;
        metadata = JSON.parse(readFileSync(resolve(dirname(compiler), "..", "package.json"), "utf8"));
    }
    catch {
        return;
    }
    if (metadata.name !== "typescript")
        return;
    const [major, minor] = String(metadata.version).split(".").map(Number);
    // --noCheck became a public CLI option in 5.6.
    if (major > 5 || (major === 5 && minor >= 6))
        process.argv.push("--noCheck");
}

/** Adapt the runner whose entry point `entrypoint` is, if any. */
async function adaptRunnerEntry(entrypoint) {
    emitSwitchedTypeScript(entrypoint);
    // A strong pass's job runs one test file: node:test and tap start a
    // process for each of the run's, and those of the others end here,
    // before they load anything.
    if ((process.env.NODE_TEST_CONTEXT || process.env.TAP_CHILD_ID) && process.env.SUPERCOV_STRONG_JOB && entrypoint) {
        if (require("./strongJob.cjs").strongJob()?.runsFile(entrypoint) === false)
            process.exit(0);
    }
    useGeneratedVitestConfig(entrypoint);
    // The Mocha CLI, the child it forks for Node options, and each --parallel
    // worker run tests through Mocha's Runner, which the adapter patches before
    // Mocha loads it.
    const isMochaEntrypoint = /\/node_modules\/(?:\.bin\/_?mocha|mocha\/(?:bin\/_?mocha(?:\.js)?|lib\/cli\/cli\.js|lib\/nodejs\/worker\.c?js))$/.test(entrypoint);
    if (isMochaEntrypoint && process.env.SUPERCOV_EVIDENCE_DIR) {
        installRuntime();
        const { adaptMocha } = await modules.import("./mocha.mjs");
        await adaptMocha(entrypoint);
    }
    // An AVA worker, a thread or a child process, runs one test file through
    // AVA's Runner, which the adapter patches before the worker loads it.
    if (/\/node_modules\/ava\/lib\/worker\/base\.js$/.test(entrypoint) && process.env.SUPERCOV_EVIDENCE_DIR) {
        installRuntime();
        const { adaptAva } = await modules.import("./ava.mjs");
        await adaptAva(entrypoint);
    }
    // The tap CLI runs each test file as a process of its own, marked with
    // TAP_CHILD_ID; the adapter patches tap's TestBase before the file loads it.
    if (process.env.TAP_CHILD_ID && process.env.SUPERCOV_EVIDENCE_DIR && entrypoint) {
        installRuntime();
        const { adaptTap } = await modules.import("./tap.mjs");
        await adaptTap(entrypoint);
    }
}

/** Point Jest's command at the run's generated config. */
function useGeneratedJestConfig() {
    // Jest reads one configuration. Ours (jest.config.mjs) reads the user's
    // the way Jest would and adds the adapter and reporter; an explicit
    // --config on the command line reaches it through the environment.
    const generatedJestConfig = resolve(__dirname, "jest.config.mjs");
    const operands = takeOperands();
    for (let index = 2; index < process.argv.length; index += 1) {
        const argument = process.argv[index];
        if (argument === "--config" || argument === "-c") {
            const value = process.argv[index + 1];
            // Expo's Jest executable forwards argv to the real Jest process.
            // Preserve the original config across that second preload; reading
            // our own config as the user's would recurse until the heap fills.
            if (value && resolve(value) !== resolve(generatedJestConfig))
                process.env.SUPERCOV_ORIGINAL_JEST_CONFIG = resolve(value);
            process.argv.splice(index, value ? 2 : 1);
            index -= 1;
        }
        else if (argument?.startsWith("--config=")) {
            const value = resolve(argument.slice("--config=".length));
            if (value !== resolve(generatedJestConfig))
                process.env.SUPERCOV_ORIGINAL_JEST_CONFIG = value;
            process.argv.splice(index, 1);
            index -= 1;
        }
        else if (/^--projects(?:=|$)/.test(argument ?? "")) {
            // Jest reads these projects without `--config`: ours reads them.
            // Like Jest's parser, up to the next option.
            let end = index + 1;
            while (end < process.argv.length && !process.argv[end].startsWith("-"))
                end += 1;
            const [first, ...others] = process.argv.splice(index, end - index);
            const values = [...(first.includes("=") ? [first.slice("--projects=".length)] : []), ...others];
            const before = JSON.parse(process.env.SUPERCOV_ORIGINAL_JEST_PROJECTS ?? "[]");
            process.env.SUPERCOV_ORIGINAL_JEST_PROJECTS = JSON.stringify([...before, ...values]);
            index -= 1;
        }
        else if (/^--coverage-?[Tt]hreshold(?:=|$)/.test(argument ?? "")) {
            // Overrides the configuration's coverageThreshold, which
            // jest.config.mjs leaves out (coverageTools.cjs says why).
            const valued = !argument.includes("=") && process.argv[index + 1]?.startsWith("{");
            process.argv.splice(index, valued ? 2 : 1);
            index -= 1;
            require("./coverageTools.cjs").noteSkippedCoverageThresholds("Jest");
        }
    }
    process.argv.push("--config", generatedJestConfig, ...operands);
}

module.exports = { adaptRunnerEntry, takeOperands, useGeneratedJestConfig };

},
"./runnerEvidence.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const { findSourceMap } = require("node:module");
const { dirname, isAbsolute, resolve, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { appendEvidenceRecord, atomicWriteFileSync, sha256Hex } = require("./atomic.cjs");
const { callSites, files, heldFile, isMeasured, localFile, maps, part, pathOf, processInstanceToken, writeNodeTestProcessTime } = require("./processStart.cjs");
const { inferTestProvenance, testTags } = require("./provenance.cjs");
const { closeSync, fsyncSync, openSync, readFileSync } = files;
const [major, minor] = process.versions.node.split(".").map(Number);

// What a test's record says of its file, the same for each of its tests.
let lastRecorded = {};
function recordedFile(runner, file, kind) {
    if (lastRecorded.runner !== runner || lastRecorded.file !== file || lastRecorded.kind !== kind)
        lastRecorded = {
            runner,
            file,
            kind,
            provenance: inferTestProvenance({ runner, file, explicitKind: kind }),
            // A node:test worker owns a test file. Journals are read in path
            // order, and the first vectors read decide which witnesses a query
            // shows. Order files independently of the workers' names, keeping
            // the writer token and the observations in each file intact.
            journal: runner === "node:test" && file
                ? `node_test-${sha256Hex(file).slice(0, 24)}`
                : runner.replace(/[^A-Za-z0-9_-]/g, "_"),
        };
    return lastRecorded;
}
// What a test's id has of the hash of what names it. They name its files too.
const ID_DIGITS = 24;
function runnerTestId(identity) {
    const parts = [
        identity.runner,
        localFile(identity.file) ?? "unknown",
        identity.line ?? 0,
        identity.column ?? 0,
        identity.name,
    ];
    // Preserve existing top-level, uniquely registered test IDs. Nested tests
    // and repeated registrations need more than a shared source/name identity.
    if (identity.role === "setup")
        parts.push("role", "setup");
    if (identity.parentTestId)
        parts.push("parent", identity.parentTestId);
    if (identity.registrationOrdinal)
        parts.push("registration", identity.registrationOrdinal);
    // Titles can themselves contain separator text. Domain-separate and encode
    // the extended identity structurally so it cannot alias a literal title.
    const key = identity.role === "setup" || identity.parentTestId || identity.registrationOrdinal
        ? JSON.stringify(["registration-v2", ...parts])
        : parts.join("\0");
    return `${identity.runner}:${sha256Hex(key).slice(0, ID_DIGITS)}`;
}
/** `testId` is given where it has been worked out: the hash behind it is most of what a scope costs. */
function runnerExecutionScope(identity, testId = runnerTestId(identity)) {
    const retry = identity.retry ?? 0;
    // Same hazard as the Playwright shim: a pooled runner's fresh workers can
    // share a pid, so the worker identity carries a per-process token.
    const workerId = `${identity.runner}-${process.env["JEST_WORKER_ID"] ?? process.pid}-${processInstanceToken()}`;
    const testKey = testId.slice(-ID_DIGITS);
    return {
        version: 1,
        runId: process.env["SUPERCOV_RUN_ID"] ?? "unscoped",
        workerId,
        testId,
        testKey,
        retry,
        // Different processes/worker threads can execute the same registration.
        // Their files must not collide even though the stable test ID is shared.
        attemptId: `${testKey}-${retry}-${processInstanceToken()}`,
    };
}
// A frame's location: a path, then `:line:column`. Bun 1.2 writes a module's
// top-level frame with a line and no column; the column is tried first, as a
// greedy path would otherwise take `file.ts:2:5` for the file `file.ts:2`.
const FRAME_WITH_COLUMN = /(?:^at (?:async )?| \()((?:file:\/\/|\/|[A-Za-z]:[\\/]|\\\\).*):(\d+):(\d+)\)?$/;
const FRAME_WITH_LINE = /(?:^at (?:async )?| \()((?:file:\/\/|\/|[A-Za-z]:[\\/]|\\\\).*):(\d+)\)?$/;
function frameLocation(entry) {
    const match = entry && (FRAME_WITH_COLUMN.exec(entry) ?? FRAME_WITH_LINE.exec(entry));
    return match ? {
        file: match[1],
        line: Number(match[2]),
        ...(match[3] === undefined ? {} : { column: Number(match[3]) }),
    } : undefined;
}
// Where Supercov writes the stacks itself (moduleHooks.cjs), the frames say
// where a call is: a stack costs several times as much to write and to read,
// and has the maps of its files read first. Undefined where Node or a
// formatter of the program's writes them, or code has no file: then a stack
// tells.
function framesAbove(boundary, limit) {
    if (maps.stack === undefined || maps.others || Error.prepareStackTrace !== maps.stack)
        return undefined;
    const sites = callSites(boundary, limit);
    return sites?.some((site) => site.isEval()) ? undefined : sites;
}
// Whether the author's column is the copy's too. What Supercov adds to a line
// of a test file before a place in it has one of Supercov's names or closes a
// wrapper; of a measured file only the map knows what is where.
function asAuthored(file, site) {
    const at = site.getPosition();
    const start = at - site.getColumnNumber() + 1;
    if (isMeasured(file) || (start > 0 && file.code[start - 1] !== "\n"))
        return false;
    return !/[)\]}]|__|\/\*/.test(file.code.slice(start, at));
}
/** Where the author has the call a frame is at, as a stack names it; undefined for a frame in no file. */
function placeOf(site) {
    const name = site.getFileName();
    if (pathOf(name) === undefined)
        return undefined;
    const place = { file: name, line: site.getLineNumber(), column: site.getColumnNumber() };
    const held = heldFile(name);
    if (held === undefined || asAuthored(held, site))
        return place;
    const authored = part("./sourceMaps.cjs").authoredPlace(name, place.line, place.column);
    return authored ? { file: authored.file, line: authored.line, column: authored.column } : place;
}
// From these versions on, Node takes the place of a test through the map it
// has of the file. Told a mapped place, it mapped that once more: each test a
// file run through tsx registers was reported at one line of it, or Node 22.3
// failed on a place its map says nothing of.
const MAPS_PLACES = typeof Bun === "undefined" && (major >= 22 || (major === 20 && minor >= 14));
const placeInCopy = (site) => ({ file: site.getFileName(), line: site.getLineNumber(), column: site.getColumnNumber() });
/** Where Node is to be told a call is, which takes that through each map it was given. */
const toldPlace = (site) => heldFile(site.getFileName())?.given ? placeInCopy(site) : placeOf(site);
/** The same where a stack tells, for a file whose map Node has; undefined for any other. */
function toldByNode(boundary) {
    const [site] = MAPS_PLACES ? callSites(boundary, Math.min(Error.stackTraceLimit, 1)) ?? [] : [];
    const name = site?.getFileName();
    if (pathOf(name) === undefined)
        return undefined;
    const held = heldFile(name);
    return (held === undefined ? findSourceMap(name) : held.given) ? placeInCopy(site) : undefined;
}
// Where Supercov's own files are: a frame in one of them is no caller.
const OWN_DIRECTORY = __dirname + sep;
// Node loading a module. A frame above one belongs to the file that asked
// for the module, which registered nothing itself: `test/index.js` that
// requires `./a.js` is not where a.js's tests are.
const LOADER_FRAME = /\(node:internal\/modules\/|^at (?:async )?node:internal\/modules\//;
// The test file this process runs, where its runner says: `node --test`
// starts a process for each, and Bun names the one it is loading. Else what
// called.
function runningTest(caller) {
    const file = typeof Bun === "undefined"
        ? process.env.NODE_TEST_CONTEXT === "child-v8" ? process.argv[1] : undefined
        : typeof Bun.main === "string" && isAbsolute(Bun.main) ? Bun.main : undefined;
    return file ? { file } : caller;
}
function projectFile(file) {
    let path = file;
    try {
        if (file.startsWith("file:"))
            path = fileURLToPath(file);
    }
    catch {
        return false;
    }
    return !/[\\/]node_modules[\\/]/.test(path) && !path.startsWith(OWN_DIRECTORY);
}
// The project's file a frame is in: undefined for one of a package's, of
// Supercov's or in no file.
function projectFileOf(site) {
    const name = site.getFileName();
    // One measured file can be made of several.
    const held = heldFile(name);
    const file = held !== undefined && isMeasured(held) ? placeOf(site).file : pathOf(name);
    return file !== undefined && projectFile(file) ? file : undefined;
}
const isLoader = (site) => String(site.getFileName()).startsWith("node:internal/modules/");
// The place in the test file, by the frames of a call that registers a test,
// and whether they led through one file of the project's alone.
function registeredIn(sites) {
    let found;
    let file;
    let files = 0;
    for (const site of sites) {
        if (isLoader(site))
            break;
        const from = projectFileOf(site);
        if (from !== undefined && from !== file) {
            found = site;
            file = from;
            files += 1;
        }
    }
    return { place: found && placeOf(found), only: files === 1 ? file : undefined };
}
// Whether these two frames, or one where a call has no more, tell all there
// is: the second is Node loading the first's file, or the node:test adapter
// calling a suite or a test of the first's file, which `within` says no other
// file of the project's led to.
function tellsAll([caller, next], within) {
    if (caller === undefined)
        return false;
    if (next === undefined || isLoader(next))
        return true;
    return within !== undefined && next.getFunctionName() === "callBody" &&
        String(next.getFileName()).startsWith(OWN_DIRECTORY) && projectFileOf(caller) === within;
}
/**
 * Where a test is registered: `caller`, what called the runner, and `test`,
 * the place in the test file that led to it. They are one for `test(...)` in
 * a test file. A library that registers tests for its users calls the runner
 * from node_modules, and a helper of the project's from a file of its own:
 * the test is the file's that called them. A caller can leave no frame at
 * all (Bun drops one that ends in `return test(...)`), or only the library's
 * (a test registered after an await): the test is then the running file's,
 * with no line.
 *
 * `only` is the project's file that led to it, where no other did: `within`
 * for what is registered in it. Two frames tell that of most tests, and a
 * stack of a hundred is most of what asking costs.
 */
function registrationLocation(boundary = registrationLocation, within = undefined) {
    const limit = Error.stackTraceLimit;
    const near = limit > 0 ? framesAbove(boundary, 2) ?? [] : [];
    const sites = tellsAll(near, within) ? near.slice(0, 1) : framesAbove(boundary, limit > 0 && limit < 100 ? 100 : limit);
    if (sites !== undefined) {
        const caller = (sites.length > 0 && toldPlace(sites[0])) || {};
        const { place, only } = registeredIn(sites);
        return { caller, test: place ?? runningTest(caller), only };
    }
    let lines;
    try {
        // Far enough to pass a library's own calls. An author who turned
        // stack traces off keeps them off.
        if (typeof limit === "number" && limit > 0 && limit < 100)
            Error.stackTraceLimit = 100;
        const error = {};
        Error.captureStackTrace(error, boundary);
        lines = typeof error.stack === "string" ? error.stack.split("\n").slice(1) : [];
    }
    catch {
        lines = [];
    }
    finally {
        if (Error.stackTraceLimit !== limit)
            Error.stackTraceLimit = limit;
    }
    const caller = frameLocation(lines[0]?.trim()) ?? {};
    let test;
    for (const line of lines) {
        const entry = line.trim();
        if (LOADER_FRAME.test(entry))
            break;
        const location = frameLocation(entry);
        if (location && projectFile(location.file) && location.file !== test?.file)
            test = location;
    }
    return { caller: toldByNode(boundary) ?? caller, test: test ?? runningTest(caller) };
}
// SUPERCOV_DURABLE_EVIDENCE_EACH_TEST=1 asks for all a finished test recorded
// to be on disk: what a server it asked or a process it started wrote for it
// is in the attempt's own journal.
function syncAttemptJournal(scope) {
    let descriptor;
    try {
        descriptor = openSync(require("./transport.cjs").serverEvidencePath(scope), "r+");
    }
    catch {
        return;
    }
    try {
        fsyncSync(descriptor);
    }
    finally {
        closeSync(descriptor);
    }
}
// `server` is the log of what the test reached in this process
// (flushBufferedServerEvidence). What its journal has, the report joins.
function writeRunnerEvidence(identity, status, scope, evidenceDirectoryOverride, phases = [], server = [], snapshot = false, durationMs = undefined) {
    const evidenceDirectory = evidenceDirectoryOverride ?? process.env["SUPERCOV_EVIDENCE_DIR"];
    if (!evidenceDirectory)
        return;
    const testFile = localFile(identity.file);
    const kind = process.env["SUPERCOV_TEST_KIND"];
    const recorded = recordedFile(identity.runner, testFile, kind);
    const tags = identity.role ? [] : testTags(identity.tags, [identity.name]);
    const payload = {
        testId: scope.testId,
        scope,
        test: identity.name,
        ...(testFile ? { testFile } : {}),
        title: identity.name.split(" > ").at(-1) ?? identity.name,
        retry: identity.retry ?? 0,
        status,
        ...(typeof durationMs === "number" ? { durationMs: Math.round(durationMs) } : {}),
        ...(identity.role ? { role: identity.role } : {}),
        provenance: tags.length === 0
            ? recorded.provenance
            : inferTestProvenance({ runner: identity.runner, file: testFile, explicitKind: kind, tags }),
        ...(phases.length > 0 ? { phases } : {}),
        runtime: [],
        browser: [],
        server,
    };
    if (process.env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1")
        syncAttemptJournal(scope);
    if (snapshot) {
        atomicWriteFileSync(resolve(process.cwd(), evidenceDirectory, `attempt-${scope.attemptId}`, "mcdc.json"), JSON.stringify(payload));
    } else {
        appendEvidenceRecord(resolve(process.cwd(), evidenceDirectory), recorded.journal, payload);
    }
}

// A failing test's stack as its author would have seen it, for the runners
// that print a stack as it is (node:test, AVA).
//
// - A frame of Supercov's is one in a file of its own, straight under a
//   `.supercov` directory or its `node_modules`. The copy lies under a
//   `.supercov` directory too, and every frame in it was once dropped for
//   that: a failing node:test test printed no frame of its own file.
//   `AsyncLocalStorage.run` is Node's frame for running a test under
//   Supercov, and goes with the frames around it.
// - The test ran in the copy, and a frame of a test file named it there.
// - Node names a module's file by its URL and a CommonJS file by its path.
//   A rewritten file is named through its source map, by path either way:
//   `at seal (/home/me/shop/src/crypto.js:3:11)` for `file:///home/...`.
// - What is left is cut to the length the author's limit allows; the
//   runtime made room for its own frames while they were on the stack.
const OWN_FRAME = /[\\/]\.supercov[\\/](?:node_modules[\\/])?[^\\/:]+\.[cm]?js:\d+/u;
const CARRIER_FRAME = /^\s*at AsyncLocalStorage\.run \(node:internal\//u;
const FRAME_PATH = /^(\s*at (?:.*? \()?)((?:\/|[A-Za-z]:[\\/])[^()]*?)(:\d+:\d+\)?)$/u;
const packageTypes = new Map();
function loadedAsModule(file) {
    if (/\.m[jt]sx?$/u.test(file))
        return true;
    if (/\.c[jt]sx?$/u.test(file))
        return false;
    const visited = [];
    let directory = dirname(file);
    let type;
    for (;;) {
        if (packageTypes.has(directory)) {
            type = packageTypes.get(directory);
            break;
        }
        visited.push(directory);
        try {
            type = JSON.parse(readFileSync(resolve(directory, "package.json"), "utf8")).type === "module";
            break;
        }
        catch {
            // No manifest here, or not one that parses: the next directory up.
        }
        const parent = dirname(directory);
        if (parent === directory) {
            type = false;
            break;
        }
        directory = parent;
    }
    for (const seen of visited)
        packageTypes.set(seen, type);
    return type;
}
//
// `whereItRan` leaves each file where the stack has it: for a printer that
// takes its working directory off a frame itself, and would not know the
// project's.
function stackAsWritten(stack, whereItRan = false) {
    const copy = process.env["SUPERCOV_PROJECT_ROOT"];
    const project = whereItRan ? undefined : process.env["SUPERCOV_SOURCE_PROJECT_ROOT"];
    const placed = (text) => copy && project && copy !== project ? text.split(copy).join(project) : text;
    const lines = stack.split("\n");
    const own = lines.map((line) => /^\s*at /u.test(line) && OWN_FRAME.test(line));
    const limit = Error.stackTraceLimit;
    let frames = 0;
    return lines
        .filter((line, index) => !own[index] && !(CARRIER_FRAME.test(line) && (own[index - 1] || own[index + 1])))
        .map((line) => {
        const frame = FRAME_PATH.exec(placed(line));
        if (!frame || !project || !isAbsolute(frame[2]) || !frame[2].startsWith(project + sep) || !loadedAsModule(frame[2]))
            return placed(line);
        return `${frame[1]}${pathToFileURL(frame[2]).href}${frame[3]}`;
    })
        .filter((line) => !/^\s*at /u.test(line) || typeof limit !== "number" || !Number.isFinite(limit) || ++frames <= limit)
        .join("\n");
}

module.exports = {
    framesAbove,
    placeOf,
    registrationLocation,
    runnerExecutionScope,
    runnerTestId,
    stackAsWritten,
    writeNodeTestProcessTime,
    writeRunnerEvidence,
};

},
"./runtime.mjs": function (exports, require, module, __filename, __dirname) { "use strict";// Buffer as it was when Supercov loaded. Tests replace globals -- axios's set
// `globalThis.Buffer = undefined` to check it copes -- and the runtime runs
// inside those tests; it must not fail where the application does not.
var capturedBuffer = typeof Buffer === "undefined" ? void 0 : Buffer;
var stringify = JSON.stringify;

// dist/transport.js
var COVERAGE_SCOPE_HEADER = "x-supercov-scope";
var COVERAGE_PHASE_HEADER = "x-supercov-phase";
var COVERAGE_SCOPE_COOKIE = "__supercov_scope";
var COVERAGE_PHASE_COOKIE = "__supercov_phase";
var COVERAGE_SCOPE_SITE_COOKIE = "__supercov_scope_site";
var COVERAGE_PHASE_SITE_COOKIE = "__supercov_phase_site";
var COVERAGE_CARRIER_ENV = "SUPERCOV_CONTEXT";
var DEFAULT_SERVER_EVIDENCE_ROOT = "/tmp/supercov-server-evidence";
// Supercov gives a process its evidence root when it starts it, so the root
// is read once per environment object, as SUPERCOV_CONTEXT is: a read of
// process.env is an interceptor's call, and a server made one for every
// record it wrote. A suite that swaps process.env for another object is read
// again.
var configuredRoot = { env: void 0, root: DEFAULT_SERVER_EVIDENCE_ROOT };
function configuredServerEvidenceRoot() {
  const env = typeof process !== "undefined" ? process.env : void 0;
  if (env === void 0 || env === null)
    return DEFAULT_SERVER_EVIDENCE_ROOT;
  if (env === configuredRoot.env)
    return configuredRoot.root;
  const configured = env["SUPERCOV_SERVER_EVIDENCE_ROOT"];
  configuredRoot = { env, root: configured ? configured : DEFAULT_SERVER_EVIDENCE_ROOT };
  return configuredRoot.root;
}
function nonEmpty(value) {
  return typeof value === "string" && value.length > 0;
}
function safeKey(value) {
  return /^[a-zA-Z0-9_-]+$/.test(value);
}
function pathComponent(value) {
  const safe = value.replace(/[^a-zA-Z0-9_-]/g, "_");
  return safe || "unscoped";
}
function encodeCoverageScope(scope) {
  return new URLSearchParams(Object.assign({
    v: String(scope.version),
    r: scope.runId,
    w: scope.workerId,
    t: scope.testId,
    k: scope.testKey,
    a: String(scope.retry),
    i: scope.attemptId
  }, scope.mutant ? { m: scope.mutant } : {})).toString();
}
function decodeCoverageScope(encoded) {
  if (!encoded)
    return void 0;
  try {
    const values = new URLSearchParams(encoded);
    const runId = values.get("r");
    const workerId = values.get("w");
    const testId2 = values.get("t");
    const testKey = values.get("k");
    const attemptId = values.get("i");
    const retry = Number(values.get("a"));
    // A strong pass's attempt names its mutant (`file#index`, `-` for none).
    const mutant = values.get("m");
    if (values.get("v") !== "1" || !nonEmpty(runId) || !nonEmpty(workerId) || !nonEmpty(testId2) || !nonEmpty(testKey) || !safeKey(testKey) || !nonEmpty(attemptId) || !safeKey(attemptId) || !Number.isSafeInteger(retry) || retry < 0 || mutant !== null && parseMutant(mutant) === void 0)
      return void 0;
    if (mutant !== null)
      enablePerRequestMutants();
    return {
      version: 1,
      runId,
      workerId,
      testId: testId2,
      testKey,
      retry,
      attemptId,
      ...(mutant !== null ? { mutant } : {})
    };
  } catch (e) {
    return void 0;
  }
}
function encodeCoverageCarrier(carrier) {
  return capturedBuffer.from(JSON.stringify(carrier), "utf8").toString("base64url");
}
function decodeCoverageCarrier(encoded) {
  if (!encoded)
    return void 0;
  try {
    const value = JSON.parse(capturedBuffer.from(encoded, "base64url").toString("utf8"));
    if (value.version !== 1)
      return void 0;
    if (value.scope) {
      const roundTrip = decodeCoverageScope(encodeCoverageScope(value.scope));
      if (!roundTrip)
        return void 0;
    }
    if (value.phaseId !== void 0 && value.phaseId.length === 0)
      return void 0;
    return value;
  } catch (e) {
    return void 0;
  }
}
function serverRunEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
  return `${root.replace(/\/+$/, "")}/${pathComponent(runId)}`;
}
function serverEvidenceDirectory(scope, root = configuredServerEvidenceRoot()) {
  return `${serverRunEvidenceDirectory(scope.runId, root)}/attempts`;
}
function serverEvidencePath(scope, root = configuredServerEvidenceRoot()) {
  return `${serverEvidenceDirectory(scope, root)}/${pathComponent(scope.attemptId)}.jsonl`;
}
// A scope's evidence directory and file, made once per scope and root: a
// server works them out for every record it writes, thousands per test.
var scopedEvidenceLocations = /* @__PURE__ */ new WeakMap();
function scopedEvidenceLocation(scope) {
  const root = configuredServerEvidenceRoot();
  const known = scopedEvidenceLocations.get(scope);
  if (known !== void 0 && known.root === root)
    return known;
  const location = { root, directory: serverEvidenceDirectory(scope, root), path: serverEvidencePath(scope, root) };
  scopedEvidenceLocations.set(scope, location);
  return location;
}
function backgroundEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
  return `${serverRunEvidenceDirectory(runId, root)}/background`;
}
function backgroundEvidencePath(runId, processId = typeof process === "undefined" ? "unknown" : String(process.pid), root = configuredServerEvidenceRoot()) {
  return `${backgroundEvidenceDirectory(runId, root)}/${pathComponent(processId)}.jsonl`;
}

// dist/runtime.js
// The collections a probe records into, called through the built-in methods
// as they were when the runtime loaded: a test that spies on
// Map.prototype.set counts the calls its own code makes, and Supercov's
// first hits made three more, failing a test that passes without it.
var builtinMapGet = Map.prototype.get;
var builtinMapSet = Map.prototype.set;
var builtinMapHas = Map.prototype.has;
var builtinSetAdd = Set.prototype.add;
var builtinSetHas = Set.prototype.has;
var builtinWeakMapGet = WeakMap.prototype.get;
var builtinWeakMapSet = WeakMap.prototype.set;
var runtimeGlobal = globalThis;
// Supercov keeps its state on globals, some first set while a test runs
// (the test's id, an async scope). A suite that checks for globals its tests
// add (Mocha's --check-leaks) lists the global object's enumerable keys, so
// each is made here, before any test, and never enumerable.
for (const name of [
  "__SUPERCOV_ACTIVATE_PROBE_CONTEXT__",
  "__SUPERCOV_ACTIVE_SCOPE__",
  "__SUPERCOV_ASSERTION_PHASE_BRIDGE__",
  "__SUPERCOV_ASSERTION_PHASE_OPENER__",
  "__SUPERCOV_ASSERTION_PHASE_STARTED__",
  "__SUPERCOV_ATTEMPT__",
  "__SUPERCOV_BROWSER_FETCH_PATCHED__",
  "__SUPERCOV_BUFFER_EXIT_INSTALLED__",
  "__SUPERCOV_BUFFER_FLUSHERS__",
  "__SUPERCOV_CHILD_PATCHED__",
  "__SUPERCOV_COLUMNS_SNAPSHOT__",
  "__SUPERCOV_COMPACT_SNAPSHOT__",
  "__SUPERCOV_COVERAGE_SNAPSHOT__",
  "__SUPERCOV_DIRECT_RUNTIME__",
  "__SUPERCOV_EMITTER_CONTEXT_MAPS__",
  "__SUPERCOV_EMITTER_PATCHED_INSTANCES__",
  "__SUPERCOV_FETCH_PATCHED__",
  "__SUPERCOV_MCDC_SNAPSHOT__",
  "__SUPERCOV_MCDC_STATES__",
  "__SUPERCOV_MCDC_TEST_ID__",
  "__SUPERCOV_MODULE_LOADS__",
  "__SUPERCOV_PHASE_ID__",
  "__SUPERCOV_RESET__",
  "__SUPERCOV_SERVER_PHASE_STORAGES__",
  "__SUPERCOV_SIGNAL_WATCH__",
  "__SUPERCOV_TERMINATION_FLUSHERS__",
  "__SUPERCOV_TERMINATION_INSTALLED__",
  "__SUPERCOV_WASM_REGIONS__",
  "__SUPERCOV_WASM_REGISTRY__",
  "__SUPERCOV_WASM_STRONG__",
  "__SUPERCOV_WORKER_EVIDENCE__",
  "__SUPERCOV_WORKER_TOKEN__",
]) {
  if (!Object.prototype.hasOwnProperty.call(runtimeGlobal, name))
    Object.defineProperty(runtimeGlobal, name, { value: void 0, writable: true, configurable: true, enumerable: false });
}
var runtimeInstanceToken = module.instance;
var runtimeInstance = runtimeInstanceToken === "__SUPERCOV_RUNTIME_INSTANCE__" ? "application" : runtimeInstanceToken;
var _a;
// A page can hold a `process` that names a version of Node, which a bundler's
// stand-in for it does. There is no file system behind that one, and what runs
// there is read from the page like any page's.
var isBrowser = !(typeof process !== "undefined" && typeof ((_a = process.versions) == null ? void 0 : _a.node) === "string" && getFs());
var _a2;
var testId = (_a2 = runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _a2 : "unscoped";
var storageKey = "__supercov_coverage_" + testId;
var phaseStorageKey = "__supercov_phase";
function vectorKey(vector) {
  let key = "";
  for (let index = 0; index < vector.values.length; index += 1) {
    const value = vector.values[index];
    key += value === null ? "-" : value ? "T" : "F";
  }
  return key + (vector.outcome ? ":T" : ":F");
}
// One of Node's own modules, where this is Node. Before 20.16 and 22.3 it has
// no `process.getBuiltinModule`, and Supercov's preload has one for it
// (processStart.cjs): without, a run there recorded no coverage at all.
function nodeModule(id) {
  if (isBrowser || typeof process === "undefined")
    return void 0;
  const get = process.getBuiltinModule || process[Symbol.for("supercov.builtin")];
  return get ? get(id) : void 0;
}
function getFs() {
  try {
    return nodeModule("node:fs");
  } catch (e) {
    return void 0;
  }
}
function emptyEventLog() {
  return { type: [], id: [], vector: [], timestampMs: [], phaseId: [], environment: [] };
}
// One slot per point of a page, shared by aliases, repeated evaluations of a
// file and calls by id. Slots keep neither a file nor an old snapshot alive.
function pointSlot(into, id) {
  let slot = builtinMapGet.call(into.points, id);
  if (slot === void 0) {
    slot = { id, epoch: 0, reset: void 0, position: -1 };
    builtinMapSet.call(into.points, id, slot);
  }
  return slot;
}
function includePoint(into, slot) {
  if (slot.reset !== into.reset) {
    slot.reset = into.reset;
    slot.position = into.hits.length;
    into.hits[slot.position] = slot.id;
  }
}
// Snapshot hits already carry their position. A restored browser event
// can also name an id absent from the hit list.
function eventObjects(log, hits) {
  const events = new Array(log.id.length);
  for (let position = 0; position < events.length; position += 1) {
    const phaseId = log.phaseId[position];
    const raw = log.id[position];
    const id = typeof raw === "number" ? hits[raw] : raw;
    events[position] = log.type[position] === "hit" ? hitEvent(id, log.timestampMs[position], phaseId, log.environment[position]) : decisionEvent(id, log.vector[position], log.timestampMs[position], phaseId, log.environment[position]);
  }
  return events;
}
function createState() {
  var _a8, _b, _c, _d;
  const state2 = {
    decisions: /* @__PURE__ */ new Map(),
    hits: [],
    points: /* @__PURE__ */ new Map(),
    reset: {},
    // The events as columns, one entry per event: a first hit of every point
    // of every test was an object of its own, millions on a large suite,
    // turned into columns again for the evidence (eventColumns).
    eventLog: emptyEventLog(),
    // Per value-position logical expression (`a && b`, `a || b`, `a ?? b`): the distinct
    // (right operand evaluated?, result truthy?) pairs seen, keyed by branch id.
    logicals: /* @__PURE__ */ new Map(),
    // Per relational comparison site ("file:line:column"): the operand
    // relations seen -- lt, eq, gt, unordered (NaN), or other (objects that
    // are not Dates) -- that decide comparison mutants, beside the coverage.
    comparisons: /* @__PURE__ */ new Map(),
    // The events already recorded, by phase: a hit by its id, anything else
    // by its type and what tells it apart (eventSeen).
    eventKeys: /* @__PURE__ */ new Map(),
    // The registered modules by key, and the numbers the next one's points
    // and decisions begin at (moduleOf).
    modules: /* @__PURE__ */ new Map(),
    nextPoint: 0,
    nextDecision: 0,
    // What a process that is no page keeps instead of the above (see "The
    // log"), but for the comparisons of a snapshot: the log of the test whose
    // snapshot is read here; the logs of the attempts that end here, by
    // attempt; every other attempt's journal, by its file; each run's work of
    // no attempt; which of those have something to write; and the log the
    // running code records in.
    snapshot: void 0,
    buffers: /* @__PURE__ */ new Map(),
    journals: /* @__PURE__ */ new Map(),
    backgrounds: /* @__PURE__ */ new Map(),
    pendingLogs: /* @__PURE__ */ new Set(),
    logSerial: 0,
    open: { epoch: Number.NaN, given: void 0, active: void 0, log: void 0, context: void 0, seen: void 0 },
    // The probes a log describes rather than numbers (describedProbe): points
    // by id, comparisons by site and outcome, and the vectors of a decision by
    // its id (moduleVectors for those of a module's).
    pointsById: /* @__PURE__ */ new Map(),
    outcomes: /* @__PURE__ */ new Map(),
    vectors: /* @__PURE__ */ new Map(),
    backgroundWriters: /* @__PURE__ */ new Map(),
    backgroundShardSizes: /* @__PURE__ */ new Map(),
    backgroundDescriptors: /* @__PURE__ */ new Map(),
    backgroundSequence: 0,
    assertionPhases: /* @__PURE__ */ new Map(),
    // `e` is the epoch: every statement probe reads it by name, and a
    // minifier keeps a property's name, so it is one letter in every bundle.
    probeV2Clock: { e: Number.NaN, fast: false },
    // Each context's epoch, by its key and by its object, and which giving out
    // of them this is (renewEpochs).
    probeV2ContextEpochs: /* @__PURE__ */ new Map(),
    probeV2ContextEpochCache: /* @__PURE__ */ new WeakMap(),
    probeV2EpochGeneration: 0,
    // What the async hook puts back when the callbacks it interrupted go on.
    probeV2SavedEpochs: [],
    probeV2NextEpoch: 1,
    probeV2HookInstalled: false,
    createdEvidenceDirectories: /* @__PURE__ */ new Set(),
    serverFlushScheduled: false,
    serverExitHookInstalled: false,
    serverTransportFailure: void 0
  };
  if (!isBrowser)
    return state2;
  try {
    const stored = JSON.parse((_a8 = localStorage.getItem(storageKey)) != null ? _a8 : "{}");
    for (const snapshot of (_b = stored.decisions) != null ? _b : []) {
      state2.decisions.set(snapshot.id, {
        id: snapshot.id,
        vectors: new Map(snapshot.vectors.map((vector) => [vectorKey(vector), vector]))
      });
    }
    for (const id of (_c = stored.hits) != null ? _c : [])
      includePoint(state2, pointSlot(state2, id));
    for (const event of (_d = stored.events) != null ? _d : [])
      recordEvent(state2, event.type, event.id, event.vector, event.timestampMs, event.phaseId, event.environment);
  } catch (e) {
  }
  return state2;
}
var _a3;
var runtimeStates = (_a3 = runtimeGlobal.__SUPERCOV_MCDC_STATES__) != null ? _a3 : /* @__PURE__ */ new Map();
runtimeGlobal.__SUPERCOV_MCDC_STATES__ = runtimeStates;
var _a4;
var state = (_a4 = runtimeStates.get(runtimeInstance)) != null ? _a4 : createState();
runtimeStates.set(runtimeInstance, state);
function createServerPhaseStorage() {
  var _a8;
  if (isBrowser || typeof process === "undefined")
    return void 0;
  try {
    const AsyncLocalStorage = (_a8 = nodeModule("node:async_hooks")) == null ? void 0 : _a8.AsyncLocalStorage;
    return AsyncLocalStorage ? new AsyncLocalStorage() : void 0;
  } catch (e) {
    return void 0;
  }
}
var _a5;
var serverPhaseStorages = (_a5 = runtimeGlobal.__SUPERCOV_SERVER_PHASE_STORAGES__) != null ? _a5 : /* @__PURE__ */ new Map();
runtimeGlobal.__SUPERCOV_SERVER_PHASE_STORAGES__ = serverPhaseStorages;
var _a6;
var serverPhaseStorage = (_a6 = serverPhaseStorages.get(runtimeInstance)) != null ? _a6 : createServerPhaseStorage();
if (serverPhaseStorage)
  serverPhaseStorages.set(runtimeInstance, serverPhaseStorage);
// Made before any test runs: what runs in its scope runs in no test's context.
var outsideContexts = createOutsideContexts();
function createOutsideContexts() {
  if (!serverPhaseStorage)
    return void 0;
  const { AsyncResource } = nodeModule("node:async_hooks");
  return AsyncResource ? new AsyncResource("SUPERCOV") : void 0;
}
// A request's work, until its response has finished: what an attempt's
// request set off and left running after it was answered -- a promise no one
// awaits, a poller a first request started that later requests' work runs
// in -- keeps the request's context, and ran as that test's long after the
// test, or any request of it, waited for it. Such work is no test's: it is
// recorded as work no request named, and a strong pass switches no
// request's mutant on there, so it runs with the server started with it
// (docs/design/strong-mutation.md). A context carries its request's
// lifetime under this key, which spreads copy and JSON leaves out.
var REQUEST_LIFETIME = Symbol.for("supercov.requestLifetime");
// A context, of a carrier or of another: what it has of the three, no more.
function contextOf(carrier) {
  const { scope, phaseId } = carrier;
  const lifetime = carrier[REQUEST_LIFETIME];
  if (lifetime)
    return { ...(scope ? { scope } : {}), ...(phaseId ? { phaseId } : {}), [REQUEST_LIFETIME]: lifetime };
  return scope ? phaseId ? { scope, phaseId } : { scope } : phaseId ? { phaseId } : {};
}
function answered(context) {
  const lifetime = context[REQUEST_LIFETIME];
  return lifetime !== void 0 && lifetime.answered;
}
// The request's lifetime, made by whichever copy of the runtime sees the
// request first. It ends once the response has finished (or its connection
// closed) and the listeners of that event have run: what they start goes
// on after it, and is no longer the request's.
function requestLifetime(request, response) {
  let lifetime = request[REQUEST_LIFETIME];
  if (lifetime !== void 0)
    return lifetime;
  lifetime = { answered: false };
  Object.defineProperty(request, REQUEST_LIFETIME, { __proto__: null, value: lifetime, configurable: true });
  const answer = () => queueMicrotask(() => {
    lifetime.answered = true;
  });
  for (const event of ["finish", "close"])
    response.once(event, answer);
  return lifetime;
}
// By the phase its records have, which can be none though it carries one.
function probeV2ContextKey(context) {
  var _b;
  const phase = currentPhaseId(context) || "unscoped";
  if (!context.scope) {
    const runId = typeof process !== "undefined" ? process.env["SUPERCOV_RUN_ID"] : void 0;
    return `background\0${(_b = runId != null ? runId : runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _b : testId}\0${phase}`;
  }
  return `scope\0${attemptKey(context.scope)}\0${phase}`;
}
function activateProbeV2Key(key) {
  let epoch = builtinMapGet.call(state.probeV2ContextEpochs, key);
  if (epoch === void 0) {
    epoch = nextProbeV2Epoch();
    builtinMapSet.call(state.probeV2ContextEpochs, key, epoch);
  }
  state.probeV2Clock.e = epoch;
  return epoch;
}
function activateNextProbeV2Epoch() {
  const epoch = nextProbeV2Epoch();
  state.probeV2Clock.e = epoch;
  return epoch;
}
// A context can have another epoch from here on. One saved around the running
// code may be of the test before, and is not put back: that code's next probe
// works out its own.
function renewEpochs() {
  state.probeV2EpochGeneration += 1;
  state.probeV2SavedEpochs.fill(Number.NaN);
}
function nextProbeV2Epoch() {
  state.probeV2NextEpoch += 1;
  if (state.probeV2NextEpoch >= 4294967295) {
    state.probeV2NextEpoch = 1;
    state.probeV2ContextEpochs.clear();
    renewEpochs();
    for (const module of state.modules.values()) {
      module.hitEpochs.fill(0);
      module.pointEpochs.fill(0);
      module.vectorEpochs.fill(0);
    }
    for (const slot of state.points.values())
      slot.epoch = 0;
    for (const probes of [state.pointsById, ...state.outcomes.values(), ...state.vectors.values()]) {
      for (const known of probes.values())
        known.epoch = 0;
    }
    state.open.epoch = Number.NaN;
  }
  return state.probeV2NextEpoch;
}
// The async hook activates the current request's context before every
// callback the server runs, and building its key and looking it up was most of
// a Next server's time in the hook. A request's context object is never
// changed once made but for its request's lifetime, and its key is made of it
// alone, so each keeps the epoch it was given until the epochs are cleared or
// its request is answered.
// Every copy of the runtime in a process shares one state, and the hook is the
// first copy's, so the cache and its generation live on that state too: a
// reset from another copy has to reach them.
var emptyProbeV2Context = Object.freeze({});
// The context a probe's records are of, given the one its code runs in
// (`openLog` tells them the same way). Code that carries no test or phase
// is the active test's where there is one: a Playwright worker runs its tests
// in turn and sets each active, and after an `await` a test's code was keyed
// as no test's, so a line an earlier test of the worker had reached there was
// that test's alone. Else a request that names no test is itself: the report
// credits its work to the test running when it came, and a second request's
// went unrecorded where the first had been. What a request left running after
// its answer is no request's.
function recordedContext(context) {
  const over = answered(context);
  if (!over && (context.scope || context.phaseId))
    return context;
  const scope = runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__;
  if (scope) {
    if (state.activeContext === void 0 || state.activeContext.scope !== scope)
      state.activeContext = { scope };
    return state.activeContext;
  }
  return over || context.request === void 0 ? emptyProbeV2Context : context;
}
function activateProbeV2Context(given) {
  // A snapshot is one test's, whichever test, request or process its work was
  // done for, and keeps a probe once a phase: that is all its contexts are.
  if (state.snapshot !== void 0)
    return activateProbeV2Key(currentPhaseId(answered(given) ? void 0 : given) || void 0);
  const context = recordedContext(given);
  // Work no request owns is keyed by the test running when it runs, which
  // changes under the same context: only a request's context keeps its epoch.
  if (!context.scope && context.request === void 0)
    return activateProbeV2Key(probeV2ContextKey(context));
  const cached = builtinWeakMapGet.call(state.probeV2ContextEpochCache, context);
  if (cached !== void 0 && cached.generation === state.probeV2EpochGeneration) {
    state.probeV2Clock.e = cached.epoch;
    return cached.epoch;
  }
  // A request that names no test is one object, and needs no key.
  const epoch = context.scope ? activateProbeV2Key(probeV2ContextKey(context)) : activateNextProbeV2Epoch();
  builtinWeakMapSet.call(state.probeV2ContextEpochCache, context, { generation: state.probeV2EpochGeneration, epoch });
  return epoch;
}
// While the speed benchmark times a run: how often a server's async hook ran
// and how often a probe then had to work out its context, said once when the
// process ends.
var serverTiming = !isBrowser && typeof process !== "undefined" && process.env && process.env["SUPERCOV_PHASE_TIMING"] === "1" ? { asyncHookCallbacks: 0, contextResolutions: 0 } : void 0;
if (serverTiming) {
  try {
    process.once("exit", () => {
      if (serverTiming.asyncHookCallbacks || serverTiming.contextResolutions)
        process.stderr.write(`[supercov-timing] server ${process.pid} asyncHookCallbacks=${serverTiming.asyncHookCallbacks} contextResolutions=${serverTiming.contextResolutions}\n`);
    });
  } catch (e) {
  }
}
// The context the running code is in: the request's store, or else the one
// the environment carries.
function runningContext() {
  const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
  if (stored !== void 0)
    return stored;
  const carried = environmentRequestContext();
  return carried !== void 0 ? carried : emptyProbeV2Context;
}
// What the async hook leaves to a callback's first probe.
function resolveProbeV2Epoch() {
  if (serverTiming)
    serverTiming.contextResolutions += 1;
  return activateProbeV2Context(runningContext());
}
// The epoch of the context a probe runs in. The clock says it once a
// callback's first probe has worked it out; while the clock is not fast it is
// worked out for every probe, and the clock left as it was (below).
function contextEpoch() {
  const clock = state.probeV2Clock;
  const epoch = clock.e;
  if (!clock.fast) {
    const worked = activateProbeV2Context(runningContext());
    clock.e = epoch;
    return worked;
  }
  return epoch === epoch ? epoch : resolveProbeV2Epoch();
}
// A statement probe trusts the clock's epoch with no check of `fast`: while
// the clock is not fast -- no async hook keeps it -- its epoch is NaN wherever
// instrumented code can run, which no recorded epoch equals, so every probe
// takes the slow path and works out its context there, as it did when probes
// checked `fast` first. What sets the epoch while not fast restores it before
// instrumented code runs, or does not set it.
function withProbeV2Context(context, callback) {
  // A request can schedule its continuation before the first instrumented
  // module registers. A hook enabled at registration can miss that pending
  // promise, leaving its probes on the caller's epoch when it resumes.
  installProbeV2AsyncHook();
  if (!state.probeV2Clock.fast)
    return callback();
  const previous = state.probeV2Clock.e;
  const generation = state.probeV2EpochGeneration;
  activateProbeV2Context(context);
  try {
    return callback();
  } finally {
    state.probeV2Clock.e = generation === state.probeV2EpochGeneration ? previous : Number.NaN;
  }
}
// Where no async hook says that a callback begins, the epoch is worked out
// where a probe reads it, from the context the storage holds there. The epoch
// a test's start had set was gone after its first `await`, and the one left
// was every such test's: a line several of Bun's tests reach after an `await`
// was the first one's alone. Only code outside any context goes by the epoch
// that was last set.
function followStoredContext(storage) {
  const clock = state.probeV2Clock;
  let outside = clock.e;
  let set = state.probeV2EpochGeneration;
  let known;
  let lifetime;
  let ended = false;
  let generation;
  let epoch;
  Object.defineProperty(clock, "e", {
    configurable: true,
    enumerable: true,
    get() {
      const context = storage.getStore();
      if (context === void 0)
        return set === state.probeV2EpochGeneration ? outside : Number.NaN;
      if (context !== known || generation !== state.probeV2EpochGeneration || lifetime !== void 0 && lifetime.answered !== ended) {
        known = context;
        lifetime = context[REQUEST_LIFETIME];
        ended = answered(context);
        epoch = activateProbeV2Context(context);
        generation = state.probeV2EpochGeneration;
      }
      return epoch;
    },
    set(value) {
      if (storage.getStore() === void 0) {
        outside = value;
        set = state.probeV2EpochGeneration;
      }
    }
  });
  state.probeV2HookInstalled = true;
  clock.fast = true;
}
function installProbeV2AsyncHook() {
  if (true) { state.probeV2HookInstalled = true; state.probeV2Clock.fast = true; return; }
  if (isBrowser || state.probeV2HookInstalled || typeof process === "undefined")
    return;
  try {
    const hooks = nodeModule("node:async_hooks");
    const createHook = hooks == null ? void 0 : hooks.createHook;
    // Bun makes a hook, says on stderr that it will never call it, and never
    // does. It need not be asked.
    if (process.versions && process.versions.bun && serverPhaseStorage) {
      followStoredContext(serverPhaseStorage);
      return;
    }
    if (!createHook)
      return;
    const epochs = state.probeV2SavedEpochs;
    let called = false;
    createHook({
      // NaN, which no epoch equals: the callback's first probe works out
      // its context. Most callbacks a server or a test runner runs reach no
      // instrumented code, and working it out here, for every one, read the
      // environment twice and built a key each time: on a Next app's suite,
      // more of the server's time than any of Supercov's other work.
      before() {
        called = true;
        if (serverTiming)
          serverTiming.asyncHookCallbacks += 1;
        epochs.push(state.probeV2Clock.e);
        state.probeV2Clock.e = NaN;
      },
      after() {
        var _a9;
        state.probeV2Clock.e = (_a9 = epochs.pop()) != null ? _a9 : state.probeV2Clock.e;
      }
    }).enable();
    // Another host may make hooks it never calls: Node calls one here.
    outsideContexts.runInAsyncScope(() => {
    });
    if (!called && serverPhaseStorage) {
      followStoredContext(serverPhaseStorage);
      return;
    }
    state.probeV2HookInstalled = true;
    state.probeV2Clock.fast = true;
  } catch (e) {
  }
}
runtimeGlobal.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__ = (browserTestId, browserPhaseId) => {
  state.probeV2Clock.fast = true;
  activateProbeV2Key(`browser\0${browserTestId}\0${browserPhaseId != null ? browserPhaseId : "unscoped"}`);
};
function decisionSnapshot() {
  return [...state.decisions.values()].map((decision) => ({
    id: decision.id,
    vectors: [...decision.vectors.values()]
  }));
}
function logicalSnapshot() {
  return [...state.logicals.entries()].map(([id, vectors]) => ({
    id,
    vectors: [...vectors.values()]
  }));
}
function comparisonSnapshot() {
  return [...state.comparisons.entries()].map(([id, outcomes]) => ({
    id,
    outcomes: [...outcomes]
  }));
}
function coverageSnapshot() {
  const snapshot = {
    decisions: decisionSnapshot(),
    hits: [...state.hits],
    events: eventObjects(state.eventLog, state.hits),
    logicals: logicalSnapshot()
  };
  if (state.comparisons.size)
    snapshot.comparisons = comparisonSnapshot();
  return snapshot;
}
// coverageSnapshot as snapshots.mjs's columnarEvents gives it, built from the
// columns the events are kept in rather than from an object per event.
function coverageSnapshotColumns() {
  const log = state.eventLog;
  const hits = [...state.hits];
  // The comparisons go with the columns as with the objects: a snapshot
  // without them reads as if no comparison ran.
  const comparisons = state.comparisons.size ? { comparisons: comparisonSnapshot() } : {};
  const decisions = decisionSnapshot();
  const logicals = logicalSnapshot();
  if (log.id.length === 0)
    return { decisions, hits, events: [], logicals, ...comparisons };
  const tables = { types: /* @__PURE__ */ new Map(), phases: /* @__PURE__ */ new Map(), environments: /* @__PURE__ */ new Map() };
  const index = (table, value) => {
    let found = table.get(value);
    if (found === void 0) {
      found = table.size;
      table.set(value, found);
    }
    return found;
  };
  const columns = { id: [], type: [], phase: [], environment: [], t: [], vector: {} };
  let previous = 0;
  for (let position = 0; position < log.id.length; position += 1) {
    const id = log.id[position];
    const slot = typeof id === "number" ? void 0 : builtinMapGet.call(state.points, id);
    columns.id.push(slot !== void 0 && slot.reset === state.reset ? slot.position : id);
    const phaseId = log.phaseId[position];
    columns.type.push(index(tables.types, log.type[position]));
    // An event built without a phase -- phaseId falsy -- has none.
    columns.phase.push(phaseId ? index(tables.phases, phaseId) : -1);
    columns.environment.push(index(tables.environments, log.environment[position]));
    columns.t.push(log.timestampMs[position] - previous);
    previous = log.timestampMs[position];
    if (log.type[position] !== "hit")
      columns.vector[position] = log.vector[position];
  }
  return {
    decisions,
    hits,
    logicals,
    ...comparisons,
    eventColumns: {
      types: [...tables.types.keys()],
      phases: [...tables.phases.keys()],
      environments: [...tables.environments.keys()],
      ...columns
    }
  };
}
function resetCoverage(testId2) {
  state.decisions.clear();
  state.hits = [];
  state.reset = {};
  state.eventLog = emptyEventLog();
  state.logicals.clear();
  state.comparisons.clear();
  state.eventKeys.clear();
  if (state.snapshot !== void 0)
    enableRuntimeSnapshotEvidence();
  state.probeV2ContextEpochs.clear();
  renewEpochs();
  activateNextProbeV2Epoch();
  if (!state.probeV2Clock.fast)
    state.probeV2Clock.e = NaN;
  if (testId2)
    runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__ = testId2;
  if (isBrowser) {
    try {
      localStorage.removeItem(storageKey);
    } catch (e) {
    }
  }
}
runtimeGlobal.__SUPERCOV_MCDC_SNAPSHOT__ = decisionSnapshot;
runtimeGlobal.__SUPERCOV_COVERAGE_SNAPSHOT__ = coverageSnapshot;
// A snapshot as the text the Playwright collector reads back. Its events
// become rows over one table of the strings they repeat -- point ids, phase
// ids, kinds -- each row in the key order of its event (`shapes`), and its
// hits indexes into the same table; snapshots.mjs's expandSnapshot gives
// back what JSON.parse of the whole would have. A large frontend's page
// holds tens of thousands of events, each naming its point, phase and
// environment in full, read back at the end of every test and from every
// page that leaves: relaying them cost the browser's own process more than
// its renderers spent running the app.
function compactSnapshotText(snapshot) {
  if (!snapshot || typeof snapshot !== "object" || !Array.isArray(snapshot.events) || !Array.isArray(snapshot.hits))
    return JSON.stringify(snapshot);
  const strings = [];
  const stringIndexes = /* @__PURE__ */ new Map();
  const intern = (value) => {
    let index = stringIndexes.get(value);
    if (index === void 0) {
      index = strings.length;
      strings.push(value);
      stringIndexes.set(value, index);
    }
    return index;
  };
  const shapes = [];
  const shapeIndexes = /* @__PURE__ */ new Map();
  const rows = [];
  for (let position = 0; position < snapshot.events.length; position += 1) {
    const event = snapshot.events[position];
    if (!event || typeof event !== "object" || Array.isArray(event))
      return JSON.stringify(snapshot);
    const fields = [];
    const values = [];
    const keys = Object.keys(event);
    for (let index = 0; index < keys.length; index += 1) {
      const value = event[keys[index]];
      // What JSON.stringify leaves out of an object.
      if (value === void 0 || typeof value === "function" || typeof value === "symbol")
        continue;
      if (typeof value === "string") {
        fields.push(`s${keys[index]}`);
        values.push(intern(value));
      } else {
        fields.push(`v${keys[index]}`);
        values.push(value);
      }
    }
    const name = fields.join("\0");
    let shape = shapeIndexes.get(name);
    if (shape === void 0) {
      shape = shapes.length;
      shapes.push(fields);
      shapeIndexes.set(name, shape);
    }
    rows.push(shape);
    for (let index = 0; index < values.length; index += 1)
      rows.push(values[index]);
  }
  const hits = [];
  for (let index = 0; index < snapshot.hits.length; index += 1) {
    if (typeof snapshot.hits[index] !== "string")
      return JSON.stringify(snapshot);
    hits.push(intern(snapshot.hits[index]));
  }
  const rest = {};
  const keys = Object.keys(snapshot);
  for (let index = 0; index < keys.length; index += 1) {
    if (keys[index] !== "events" && keys[index] !== "hits")
      rest[keys[index]] = snapshot[keys[index]];
  }
  return JSON.stringify({ supercovCompactSnapshot: 1, order: keys, rest, strings, shapes, rows, hits });
}
runtimeGlobal.__SUPERCOV_COMPACT_SNAPSHOT__ = compactSnapshotText;
// The text of a snapshot as the Playwright collector stores it: what
// JSON.stringify(columnarEvents(coverageSnapshot())) writes, made from the
// columns the events are kept in. Read through compactSnapshotText, every
// event became an object, then a row, and the collector made each an object
// again and then a column: on a page of 30,000 events, 26 ms at the end of
// each test against 7.
runtimeGlobal.__SUPERCOV_COLUMNS_SNAPSHOT__ = () => JSON.stringify(coverageSnapshotColumns());
runtimeGlobal.__SUPERCOV_RESET__ = resetCoverage;
// A dedicated worker blocked in `Atomics.wait` runs no evaluation, so the
// test runner could not read its evidence and reported the test as a lower
// bound: Actual's database worker waits that way between every query. The
// worker pushes its evidence to its pages instead, on a BroadcastChannel,
// each time it is about to block with something recorded since its last
// push; a worker that wakes and records something new says its push is no
// longer current. A page keeps the latest push of each worker, and the runner
// reads that when the worker itself does not answer: complete when current.
var workerEvidenceChannelName = "__supercov_worker_evidence__";
var workerEvidence = null;
function workerEvidenceChanged() {
  if (workerEvidence === null || workerEvidence.changed)
    return;
  workerEvidence.changed = true;
  if (!workerEvidence.pushed)
    return;
  workerEvidence.pushed = false;
  try {
    workerEvidence.channel.postMessage({ token: workerEvidence.token, current: false });
  } catch (e) {
  }
}
function pushWorkerEvidence() {
  if (workerEvidence === null || workerEvidence.pushed)
    return;
  workerEvidence.changed = false;
  workerEvidence.pushed = true;
  try {
    workerEvidence.channel.postMessage({ token: workerEvidence.token, url: workerEvidence.url, current: true, snapshot: coverageSnapshot() });
  } catch (e) {
    workerEvidence.pushed = false;
  }
}
(function installWorkerEvidenceTransport() {
  if (!isBrowser || typeof BroadcastChannel !== "function")
    return;
  if (typeof WorkerGlobalScope === "function" && runtimeGlobal instanceof WorkerGlobalScope) {
    if (typeof Atomics !== "object" || typeof Atomics.wait !== "function" || runtimeGlobal.__SUPERCOV_WORKER_TOKEN__)
      return;
    try {
      const token = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
      const url = runtimeGlobal.location ? String(runtimeGlobal.location.href) : "";
      workerEvidence = { channel: new BroadcastChannel(workerEvidenceChannelName), token, url, changed: true, pushed: false };
      runtimeGlobal.__SUPERCOV_WORKER_TOKEN__ = token;
      const wait = Atomics.wait;
      Atomics.wait = function wait2(typedArray, index, value, timeout) {
        pushWorkerEvidence();
        return Reflect.apply(wait, Atomics, arguments);
      };
    } catch (e) {
      workerEvidence = null;
    }
    return;
  }
  if (typeof document === "undefined" || runtimeGlobal.__SUPERCOV_WORKER_EVIDENCE__)
    return;
  const received = /* @__PURE__ */ new Map();
  try {
    const channel = new BroadcastChannel(workerEvidenceChannelName);
    channel.onmessage = (event) => {
      const message = event.data;
      if (!message || typeof message.token !== "string")
        return;
      const pushed = received.get(message.token);
      if (message.current)
        received.set(message.token, { url: message.url, snapshot: message.snapshot, current: true });
      else if (pushed)
        pushed.current = false;
    };
  } catch (e) {
    return;
  }
  runtimeGlobal.__SUPERCOV_WORKER_EVIDENCE__ = () => Array.from(received, ([token, pushed]) => ({ token, url: pushed.url, current: pushed.current, snapshot: pushed.snapshot }));
})();
var persistBrowserListenersInstalled = false;
// How much evidence the document holds. Every part of it only grows until a
// reset, so the same size twice is the same evidence.
function evidenceSize() {
  let size = state.hits.length + state.eventLog.id.length;
  for (const decision of state.decisions.values())
    size += decision.vectors.size;
  for (const vectors of state.logicals.values())
    size += vectors.size;
  for (const outcomes of state.comparisons.values())
    size += outcomes.size;
  return size;
}
// The evidence's size when this document gave it to the Playwright collector
// on the way out. Its next document need not inherit it then: carried through
// localStorage as well, every page of a test parsed all the evidence of the
// pages before it on load and wrote it all again on leaving, a test of thirty
// pages paying for the first one thirty times, and the collector merged the
// same evidence once per page. What runs after the hand-over -- the rest of a
// handler that set `location.href`, a render it started -- is still carried.
var handedOverSize = -1;
function persistBrowserNow() {
  if (!isBrowser)
    return;
  try {
    if (handedOverSize === evidenceSize())
      localStorage.removeItem(storageKey);
    else
      localStorage.setItem(storageKey, JSON.stringify(coverageSnapshot()));
  } catch (e) {
  }
}
// The Playwright collector's binding takes the evidence of a document that
// is about to leave. localStorage gives it to the next document only on the
// same origin: a click that sent the page to another one (an admin's
// masquerade link, a sign-in redirect) lost every hit it made. Called from
// `pagehide` the binding never reached the collector; from `beforeunload`
// it does.
function handOverBrowser() {
  try {
    if (typeof runtimeGlobal.__supercovLeaving === "function") {
      runtimeGlobal.__supercovLeaving(compactSnapshotText(coverageSnapshot()));
      handedOverSize = evidenceSize();
    }
  } catch (e) {
  }
}
function persistBrowser() {
  if (!isBrowser)
    return;
  // Persistence exists so evidence survives navigation, so it is written
  // when the page leaves. Written after every macrotask that recorded
  // anything, the whole snapshot was serialized again and again: a large
  // instrumented frontend doubled a Playwright suite's time. A page the
  // test closes is read by the collector before it closes.
  if (persistBrowserListenersInstalled)
    return;
  persistBrowserListenersInstalled = true;
  try {
    addEventListener("beforeunload", handOverBrowser);
    // An iframe the page removes (a client-side navigation away from the
    // page that held it, an embed closed) gets no `beforeunload`: what it ran
    // went with it, though the test clicked in it. Its `pagehide` reaches the
    // collector, unlike a top-level document's.
    if (typeof window !== "undefined" && window !== window.top)
      addEventListener("pagehide", handOverBrowser);
    addEventListener("pagehide", persistBrowserNow);
    addEventListener("visibilitychange", () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden")
        persistBrowserNow();
    });
  } catch (e) {
  }
}
function attemptKey(scope) {
  return `${scope.runId}\0${scope.workerId}\0${scope.attemptId}`;
}
// The log
//
// A process that is no page keeps what it reaches as numbers. A test reaches
// hundreds of probes, each for the first time in its attempt: described one by
// one, by name and in full, they were most of what recording a test cost, in
// the tests' processes and in what those wrote.
//
// A log is one attempt's (node:test, AVA, tap, a server), a run's work of no
// attempt, or what a process did since it was last asked, which its runner's
// adapter says whose it was (Mocha, Vitest, Jest). `ids` has a number for
// each probe a context reached, once, in the order they were. Its lowest two
// bits say what it is (coverage_report.rs reads them):
//
//   4 * point                                  the point's hit
//   4 * (4 * point + outcome) + 1              what a selection there gave
//   4 * (DECISION_KEYS * decision + key) + 2   a vector of the decision
//   4 * index + 3                              one of the log's own `probes`
//
// `point` and `decision` count through the process's modules (moduleOf), and
// `modules` lists those a log names: `[key, first point, points, first
// decision, decisions]`. What no module numbers is described, in `probes`. When
// and where the ids were reached is in `marks`, one for each change of either:
// `[position, context, milliseconds]`, from which of the `ids` on, an index
// into `contexts` (a phase, and the request of work no attempt names), and the
// time since the mark before.
const NARROW_DECISION = 6;
// One more than the largest vectorOffsets key of a narrow decision.
const DECISION_KEYS = 4 * 3 ** NARROW_DECISION;
// An attempt that ends in this process keeps its log until then, and hands it
// to its result. A journal's leaves with every turn. A snapshot's is of no
// attempt, and names none of the requests its work was done for.
function newLog(runId, scope, location, journal) {
  return startTables({
    runId,
    scope,
    location,
    journal,
    // By phase; the background's of a request by the request's context first.
    contextsByPhase: /* @__PURE__ */ new Map(),
    contextsByRequest: journal && scope === void 0 ? /* @__PURE__ */ new WeakMap() : void 0,
    // What a process notes beside its work, as lines (noteServedAttempt).
    notes: "",
    // Which tables these are: a module, a probe or a context knows by it
    // whether it is in them.
    serial: 0,
    modules: void 0,
    probes: void 0,
    contexts: void 0,
    marks: void 0,
    ids: void 0,
    time: 0,
    context: void 0
  });
}
function startTables(log) {
  log.serial = state.logSerial += 1;
  log.modules = [];
  log.probes = [];
  log.contexts = [];
  log.marks = [];
  log.ids = [];
  log.time = 0;
  log.context = void 0;
  return log;
}
// A module recorded in two logs by turns is listed at each turn.
function tablesOf(log) {
  return { modules: Array.from(new Set(log.modules)), probes: log.probes, contexts: log.contexts, marks: log.marks, ids: log.ids };
}
// A probe is recorded once in a context: a record in another context leaves
// that one's epoch on it, and then it is recorded in the first again. What a
// context has recorded is asked only where it can matter: a journal's contexts
// always know (`seen`), as their ids have left, and one of an attempt's from
// the first time it is returned to. Its records up to there are one stretch,
// in which no other context's came between.
// An attempt's work in no phase never asks where the report can find its phase
// by the time, so each time counts. In a node:test test there is none to find:
// outside its assertions no phase means just that (coverage_report.rs), and one
// that checks its work in a loop would say all of it again after every check.
function recordedIn(log, context) {
  const seen = /* @__PURE__ */ new Set();
  const end = log.context === context ? log.ids.length : context.end;
  for (let position = context.start; position < end; position += 1) {
    const id = log.ids[position];
    builtinSetAdd.call(seen, id % 4 === 3 ? log.probes[(id - 3) / 4] : id);
  }
  return seen;
}
// The log of the running code, and its context there. An epoch is one context's,
// but for the phase a runner gives its process and the test it has active,
// which `record` compares as well.
function openLog(open, epoch) {
  open.epoch = epoch;
  open.given = runtimeGlobal.__SUPERCOV_PHASE_ID__;
  open.active = runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__;
  const carried = carriedRequestContext();
  const phaseId = currentPhaseId(carried) || void 0;
  const scope = carried ? carried.scope : open.active;
  const log = open.log = state.snapshot !== void 0 ? state.snapshot : scope ? attemptLog(scope) : backgroundLog(process.env["SUPERCOV_RUN_ID"]);
  if (log === void 0)
    return;
  let contexts = log.contextsByPhase;
  let request;
  if (log.contextsByRequest !== void 0) {
    // Work done while handling a request that named no test -- a webhook a
    // mock server sends -- says so, with the request's number: the report
    // credits it to the test running when it came, and a later request's work
    // belongs to whichever test was running then.
    const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
    if (stored && stored.request && !answered(stored)) {
      request = stored.request;
      contexts = builtinWeakMapGet.call(log.contextsByRequest, stored);
      if (contexts === void 0) {
        contexts = /* @__PURE__ */ new Map();
        builtinWeakMapSet.call(log.contextsByRequest, stored, contexts);
      }
    }
  }
  let context = builtinMapGet.call(contexts, phaseId);
  if (context === void 0) {
    const described = {};
    if (phaseId !== void 0)
      described.phaseId = phaseId;
    if (request !== void 0)
      described.request = request;
    const once = phaseId !== void 0 || scope === void 0 || log === state.snapshot || String(scope.testId).startsWith("node:test:");
    context = { described, log: 0, index: 0, start: 0, end: 0, once, seen: void 0 };
    if (context.once && log.journal)
      context.seen = /* @__PURE__ */ new Set();
    builtinMapSet.call(contexts, phaseId, context);
  } else if (context.once && context.seen === void 0) {
    context.seen = recordedIn(log, context);
  }
  open.context = context;
  open.seen = context.seen;
}
function attemptLog(scope) {
  if (!scope.runId)
    return void 0;
  const buffered = builtinMapGet.call(state.buffers, cachedAttemptKey(scope));
  if (buffered !== void 0)
    return buffered;
  const location = scopedEvidenceLocation(scope);
  let log = builtinMapGet.call(state.journals, location.path);
  if (log === void 0) {
    log = newLog(scope.runId, scope, location, true);
    builtinMapSet.call(state.journals, location.path, log);
  }
  return log;
}
function backgroundLog(runId) {
  if (!runId)
    return void 0;
  let log = builtinMapGet.call(state.backgrounds, runId);
  if (log === void 0) {
    log = newLog(runId, void 0, void 0, true);
    builtinMapSet.call(state.backgrounds, runId, log);
  }
  return log;
}
// Records what a probe saw in the context of `epoch`: `number` is a probe of
// `module`, and `known` one that is described instead (describedProbe). Its
// caller has seen that the probe was not the last recorded in this epoch.
function record(epoch, module, number, known) {
  const open = state.open;
  if (open.epoch !== epoch || open.given !== runtimeGlobal.__SUPERCOV_PHASE_ID__ || open.active !== runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__)
    openLog(open, epoch);
  const log = open.log, seen = open.seen;
  if (log === void 0)
    return;
  const name = known === void 0 ? number : known.probe;
  if (seen !== void 0 && builtinSetHas.call(seen, name))
    return;
  const now = Date.now();
  if (now !== log.time || open.context !== log.context)
    markLog(log, open.context, now);
  const listed = known === void 0 ? module : known;
  if (listed.log !== log.serial) {
    listed.log = log.serial;
    if (known === void 0) {
      log.modules[log.modules.length] = module.row;
    } else {
      known.index = log.probes.length;
      log.probes[known.index] = known.probe;
    }
  }
  log.ids[log.ids.length] = known === void 0 ? number : 4 * known.index + 3;
  if (seen !== void 0)
    builtinSetAdd.call(seen, name);
}
// What comes after is of `context`, at `now`.
function markLog(log, context, now) {
  if (log.journal) {
    // Fail closed with the original context: after one transport failure the
    // very next probe re-raises it synchronously.
    if (state.serverTransportFailure)
      throw state.serverTransportFailure;
    if (log.ids.length >= 2048)
      flushJournals();
    if (log.ids.length === 0)
      awaitFlush(log);
  }
  // A clock a test replaced can say anything.
  const time = Number.isSafeInteger(Math.trunc(now)) ? Math.trunc(now) : log.time;
  const position = log.ids.length;
  if (context !== log.context) {
    if (log.context !== void 0)
      log.context.end = position;
    if (context.log !== log.serial) {
      context.log = log.serial;
      context.index = log.contexts.length;
      context.start = position;
      log.contexts[context.index] = context.described;
    }
  } else if (time === log.time) {
    return;
  }
  log.marks[log.marks.length] = [position, context.index, time - log.time];
  log.time = time;
  log.context = context;
}
// What is kept of a probe no module numbers: the epoch it was last recorded
// in, what a log says of it, and where the last log to say so has that.
function describedProbe(probes, key) {
  let known = builtinMapGet.call(probes, key);
  if (known === void 0) {
    known = { epoch: 0, probe: void 0, log: 0, index: 0 };
    builtinMapSet.call(probes, key, known);
  }
  return known;
}
function mapIn(maps, key) {
  let map = builtinMapGet.call(maps, key);
  if (map === void 0) {
    map = /* @__PURE__ */ new Map();
    builtinMapSet.call(maps, key, map);
  }
  return map;
}
// Notes, once per test attempt, that this process served a request naming
// it. A request here that names no test is credited by time only among the
// attempts this process served: with a server per worker, the worker's test,
// whatever the other workers run meanwhile.
function noteServedAttempt(scope) {
  if (!state.servedAttempts)
    state.servedAttempts = /* @__PURE__ */ new Set();
  const key = attemptKey(scope);
  if (state.servedAttempts.has(key))
    return;
  state.servedAttempts.add(key);
  const log = backgroundLog(scope.runId);
  if (log === void 0 || state.serverTransportFailure)
    return;
  log.notes += stringify({ type: "served", id: scope.attemptId, timestampMs: Date.now() }) + "\n";
  awaitFlush(log);
}
// Numbers the requests a server handles that name no test.
function nextUnscopedRequest() {
  state.unscopedRequests = (state.unscopedRequests || 0) + 1;
  return state.unscopedRequests;
}
function beginBufferedServerEvidence(scope) {
  if (isBrowser)
    return;
  holdSignals();
  switchWasmOwner(scope);
  const key = attemptKey(scope);
  if (state.buffers.has(key))
    return;
  state.buffers.set(key, newLog(scope.runId, scope, scopedEvidenceLocation(scope), false));
  state.open.epoch = Number.NaN;
}
// Ends an attempt's log. `inline` asks for its tables, for the attempt's
// result to carry in its own single append; undefined where there is nothing,
// or the attempt's journal has it.
function flushBufferedServerEvidence(scope, inline = false) {
  if (isBrowser)
    return void 0;
  switchWasmOwner(void 0);
  const key = attemptKey(scope);
  const log = state.buffers.get(key);
  if (log === void 0)
    return void 0;
  state.buffers.delete(key);
  state.open.epoch = Number.NaN;
  if (log.ids.length === 0)
    return void 0;
  const { path } = log.location;
  // Where another writer has started the attempt's journal, that one's order
  // is kept. A later writer starts it with its own scope, and the report joins
  // it after the result's.
  if (inline && !state.journals.has(path) && !getFs().existsSync(path))
    return { scope, log: tablesOf(log) };
  flushJournals();
  writeLog(log);
  return void 0;
}
// From here on this process keeps what it does as one test's, until it is
// reset: the next one's.
function enableRuntimeSnapshotEvidence() {
  state.snapshot = newLog(void 0, void 0, void 0, false);
  state.open.epoch = Number.NaN;
}
// What it did since then, as a test's record carries it.
function runtimeSnapshot() {
  const snapshot = { log: tablesOf(state.snapshot) };
  if (state.comparisons.size)
    snapshot.comparisons = comparisonSnapshot();
  return snapshot;
}
function flushAllBufferedServerEvidence() {
  for (const log of Array.from(state.buffers.values()))
    flushBufferedServerEvidence(log.scope);
}
// The file this process writes a run's work of no attempt to, once it has.
function flushBufferedBackgroundEvidence(runId) {
  return state.backgroundWriters.get(runId);
}
function writeExclusiveBackgroundRecord(fs, runId, writer, initialSequence, payload) {
  let sequence = initialSequence;
  for (let attempt = 0; attempt < 1e4; attempt += 1) {
    const candidate = backgroundEvidencePath(runId, `${writer}-${sequence++}`);
    try {
      fs.writeFileSync(candidate, payload, { flag: "wx" });
      return sequence;
    } catch (error) {
      if (error.code === "EEXIST")
        continue;
      throw error;
    }
  }
  throw Object.assign(new Error("Could not allocate a collision-free Supercov background evidence record"), { code: "SUPERCOV_BACKGROUND_COLLISION_LIMIT" });
}
var systemRandom = Math.random;
function backgroundWriterToken(clone) {
  // V8 seeds each process's `Math.random` from the system, and Node's
  // cryptography takes milliseconds to load. Clones of one process share that
  // state: a remote guest, and a writer that met one, ask the system.
  if (!clone && !process.env["SUPERCOV_EXECUTION_LOG_SHARD"])
    return Math.floor(systemRandom() * 4294967296).toString(16);
  try {
    const crypto = nodeModule("node:crypto");
    if (crypto)
      return crypto.randomBytes(4).toString("hex");
  } catch (e) {
  }
  return Math.floor(Math.random() * 4294967295).toString(16);
}
// Every writer says, before its first record, that it records the values its
// comparisons, selections and probes see: a writer that does not, a runtime
// older than them, leaves its silence about values unread rather than read as
// "never seen". An attempt's file says its scope there too, and each line
// without one is of the scope of the line before it in the same file.
function writeLog(log) {
  const fs = getFs();
  const text = log.notes + (log.ids.length === 0 ? "" : stringify({ log: tablesOf(log) }) + "\n");
  log.notes = "";
  startTables(log);
  try {
    if (log.scope === void 0)
      writeBackgroundLines(fs, log.runId, text);
    else
      appendAttemptLines(fs, log, text);
  } catch (cause) {
    const failure = serverTransportError(log.runId, cause);
    if (log.journal)
      state.serverTransportFailure = failure;
    throw failure;
  }
}
// In a container Supercov's `docker` launcher mounts the run's directory
// into, its user (root) owns what it creates there, and the run, outside,
// could not remove what went in it. There each directory made is opened to
// all.
function makeEvidenceDirectory(fs, directory) {
  const first = fs.mkdirSync(directory, { recursive: true });
  markContainerWriting(fs);
  if (!first || typeof process === "undefined" || !process.env || process.env.SUPERCOV_CONTAINER !== "1")
    return;
  let current = first;
  const opened = [current];
  for (const part of directory.slice(first.length).split(/[\\/]/).filter(Boolean)) {
    current = `${current}/${part}`;
    opened.push(current);
  }
  for (const made of opened) {
    try {
      fs.chmodSync(made, 0o777);
    } catch (e) {
    }
  }
}
// A container Supercov's relay measured says, once, that its evidence could
// be written: one that never does -- a server stopped at its first probe, a
// directory it may not write -- is named when the run ends.
function markContainerWriting(fs) {
  const mark = typeof process !== "undefined" && process.env ? process.env.SUPERCOV_CONTAINER_MARK : void 0;
  if (!mark || state.containerMarked)
    return;
  state.containerMarked = true;
  try {
    fs.mkdirSync(mark.slice(0, mark.lastIndexOf("/")), { recursive: true });
    fs.writeFileSync(mark, "", { mode: 0o666 });
    fs.chmodSync(mark, 0o666);
  } catch (e) {
  }
}
function writeBackgroundLines(fs, runId, payload) {
  var _a8;
  const directory = backgroundEvidenceDirectory(runId);
  if (!state.createdEvidenceDirectories.has(directory)) {
    makeEvidenceDirectory(fs, directory);
    state.createdEvidenceDirectories.add(directory);
  }
  let path = state.backgroundWriters.get(runId);
  let clone = false;
  // A pid is not an identity: pool VMs restored from one snapshot run clones
  // of this very process, same pid and same cached shard path, and their
  // appends over a shared mount tear each other's lines. The shard name gets
  // a fresh random token, and an append that finds the file a different size
  // than this writer left it has met a clone: it moves to a new shard.
  if (path) {
    let currentSize = -1;
    try {
      currentSize = fs.statSync(path).size;
    } catch (e) {
    }
    if (currentSize !== (state.backgroundShardSizes.has(path) ? state.backgroundShardSizes.get(path) : -1)) {
      closeBackgroundShard(fs, path);
      path = void 0;
      clone = true;
    }
  }
  if (!path) {
    const shard = (_a8 = process.env["SUPERCOV_EXECUTION_LOG_SHARD"]) != null ? _a8 : "process";
    const writer = `${shard}-${process.pid}-${backgroundWriterToken(clone)}`;
    // A writer's records are read together, by its name.
    payload = stringify({ type: "values" }) + "\n" + payload;
    const nextSequence = writeExclusiveBackgroundRecord(fs, runId, writer, state.backgroundSequence, payload);
    state.backgroundSequence = nextSequence;
    path = backgroundEvidencePath(runId, `${writer}-${nextSequence - 1}`);
    state.backgroundWriters.set(runId, path);
    state.backgroundShardSizes.set(path, capturedBuffer.byteLength(payload));
    return;
  }
  let descriptor = state.backgroundDescriptors.get(path);
  if (descriptor === void 0) {
    descriptor = fs.openSync(path, "a");
    state.backgroundDescriptors.set(path, descriptor);
  }
  const bytes = capturedBuffer.from(payload);
  writeAllSync(fs, descriptor, bytes);
  state.backgroundShardSizes.set(path, (state.backgroundShardSizes.get(path) || 0) + bytes.length);
}
function closeBackgroundShard(fs, path) {
  const descriptor = state.backgroundDescriptors.get(path);
  if (descriptor === void 0)
    return;
  state.backgroundDescriptors.delete(path);
  try {
    fs.closeSync(descriptor);
  } catch (e) {
  }
}
var _a7;
// What a process has recorded and not yet written is lost where it ends
// without an "exit": replaced by another program (`process.execve`, a cache
// front end that hands itself over to the runner's Node), aborted, or ended by
// a signal. `flush` is called before each of these too.
function flushOnTermination(flush) {
  var _a9;
  if (typeof process === "undefined")
    return;
  const flushers = (_a9 = runtimeGlobal.__SUPERCOV_TERMINATION_FLUSHERS__) != null ? _a9 : /* @__PURE__ */ new Set();
  runtimeGlobal.__SUPERCOV_TERMINATION_FLUSHERS__ = flushers;
  flushers.add(flush);
  if (runtimeGlobal.__SUPERCOV_TERMINATION_INSTALLED__)
    return;
  runtimeGlobal.__SUPERCOV_TERMINATION_INSTALLED__ = true;
  try {
    process.on("exit", drainBeforeEnd);
  } catch (e) {
  }
  beforeCall("execve", drainBeforeEnd);
  beforeCall("abort", drainBeforeEnd);
  // Sent to the process itself, or to a group it may be in, a signal acts at
  // once, where nothing watches for it.
  beforeCall("kill", (pid, signal) => {
    if (signal === 0 || pid > 0 && Number(pid) !== process.pid)
      return;
    drainBeforeEnd();
    const watch = signalWatch();
    if (watch) {
      ENDING_SIGNALS.forEach((name) => watch.stop(name));
      watch.held = false;
    }
  });
}
function drainBeforeEnd() {
  var _a9;
  for (const flush of (_a9 = runtimeGlobal.__SUPERCOV_TERMINATION_FLUSHERS__) != null ? _a9 : []) {
    try {
      flush();
    } catch (e) {
    }
  }
}
function beforeCall(name, before) {
  try {
    const original = process[name];
    if (typeof original === "function")
      process[name] = { [name]() {
        before.apply(void 0, arguments);
        return original.apply(this, arguments);
      } }[name];
  } catch (e) {
  }
}
// A suite stops a server it started once that says it is ready, often in the
// middle of the turn that said so, and a signal nothing listens for ends a
// process at once. From the first thing a process has to write, these wait
// until its turn is over: it writes, and ends by the signal.
//
// Node watches a signal for as long as `process` has a listener for it. One of
// Supercov's would be seen: signal-exit ends a process only where all
// listeners are its own, a test counts them, or emits a signal itself. So
// Node's own two functions are asked instead, and `process.emit`, which Node
// calls when a signal it watches comes, is Supercov's while they begin. A
// signal the program listens for already they leave alone, and they stop
// watching once it no longer does: the next thing to write asks again.
//
// A script that never ends its turn is not ended by these signals where it has
// something to write, as where the program listens for them.
var ENDING_SIGNALS = ["SIGTERM", "SIGINT", "SIGHUP", "SIGBREAK"];
function signalWatch() {
  if (runtimeGlobal.__SUPERCOV_SIGNAL_WATCH__ !== void 0)
    return runtimeGlobal.__SUPERCOV_SIGNAL_WATCH__;
  // None in a worker, which no signal reaches, and in Bun.
  let watch = null;
  try {
    // The process itself: Jest gives a test file a copy of it.
    const real = nodeModule("node:process");
    const start = real.listeners("newListener").find((listener) => listener.name === "startListeningIfSignal");
    const stop = real.listeners("removeListener").find((listener) => listener.name === "stopListeningIfSignal");
    if (start && stop) {
      watch = { real, start, stop, kill: real.kill, held: false };
      real.on("removeListener", (name) => {
        if (ENDING_SIGNALS.indexOf(name) >= 0)
          watch.held = false;
      });
    }
  } catch (e) {
  }
  return runtimeGlobal.__SUPERCOV_SIGNAL_WATCH__ = watch;
}
function holdSignals() {
  const watch = signalWatch();
  if (watch === null || watch.held)
    return;
  watch.held = true;
  const { real, start } = watch;
  const own = Object.getOwnPropertyDescriptor(real, "emit");
  try {
    real.emit = endBySignal;
    // What handles a signal runs in the context that began to watch it: in
    // no test's.
    outsideContexts.runInAsyncScope(() => ENDING_SIGNALS.forEach((name) => start(name)));
  } catch (e) {
  } finally {
    if (own)
      Object.defineProperty(real, "emit", own);
    else
      delete real.emit;
  }
}
function endBySignal(signal) {
  const { real, kill } = signalWatch();
  if (real.listenerCount(signal) > 0)
    return real.emit.apply(real, arguments);
  kill.call(real, real.pid, signal);
}
// Rust compiled to wasm and measured by the Rust frontend keeps what it ran
// in the module's memory, behind `__supercov_region_<crate>`. When the run
// measures such a crate (SUPERCOV_WASM_REGIONS, or the page flag the
// Playwright fixture sets), every instance the process or page creates is
// remembered, and its regions are taken -- copied and cleared -- at each
// test's edges: what was taken belongs to the test that just ended, or to no
// test. The Rust run reads the takes and credits each to its test.
var WASM_REGION_PREFIX = "__supercov_region_";
function wasmRegionsWanted() {
  if (runtimeGlobal.__SUPERCOV_WASM_REGIONS__ === true)
    return true;
  return typeof process !== "undefined" && process.env != null && process.env.SUPERCOV_WASM_REGIONS === "1";
}
// A strong pass over Rust compiled to wasm: the mutant each instance runs is
// handed to it through its exports (SUPERCOV_WASM_STRONG names the crates'
// directories, `docs/design/mutation-drivers.md`).
function wasmStrongRoots() {
  if (Array.isArray(runtimeGlobal.__SUPERCOV_WASM_STRONG__))
    return runtimeGlobal.__SUPERCOV_WASM_STRONG__;
  const named = typeof process !== "undefined" && process.env != null ? process.env.SUPERCOV_WASM_STRONG : void 0;
  if (typeof named !== "string" || named === "")
    return void 0;
  if (parsedWasmRoots === void 0 || parsedWasmRoots[0] !== named)
    parsedWasmRoots = [named, JSON.parse(named)];
  return parsedWasmRoots[1];
}
var parsedWasmRoots;
function installWasmRegistry() {
  if (runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ || typeof WebAssembly === "undefined" || !(wasmRegionsWanted() || wasmStrongRoots()))
    return;
  runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ = true;
  if (!runtimeGlobal.__supercovWasm)
    runtimeGlobal.__supercovWasm = [];
  registerWasmRealm(runtimeGlobal);
}
/** Remember the instances another realm creates too: Jest runs each test file in a context with a `WebAssembly` of its own. */
function registerWasmRealm(realm) {
  if (!runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ || !realm || !realm.WebAssembly)
    return;
  // By the `WebAssembly` itself: a flag on the realm's global would show
  // through in a context that exposes the outer globals, as Jest's does.
  if (!runtimeGlobal.__supercovWasmRealms)
    runtimeGlobal.__supercovWasmRealms = new WeakSet();
  const wasm = realm.WebAssembly;
  if (runtimeGlobal.__supercovWasmRealms.has(wasm))
    return;
  runtimeGlobal.__supercovWasmRealms.add(wasm);
  const instances = runtimeGlobal.__supercovWasm;
  const Instance = wasm.Instance;
  function Recorded(module, imports) {
    const instance = new Instance(module, imports);
    holdSignals();
    instances.push(instance);
    activateWasm(instance);
    return instance;
  }
  Recorded.prototype = Instance.prototype;
  try {
    wasm.Instance = Recorded;
  } catch (e) {
  }
  ["instantiate", "instantiateStreaming"].forEach(function(name) {
    const original = wasm[name];
    if (typeof original !== "function")
      return;
    try {
      wasm[name] = function() {
        return original.apply(wasm, arguments).then(function(result) {
          const instance = result instanceof Instance ? result : result.instance;
          holdSignals();
          instances.push(instance);
          activateWasm(instance);
          return result;
        });
      };
    } catch (e) {
    }
  });
}
/**
 * Switches the active mutant on in a wasm instance, as the Rust strong
 * runtime exports it: the mutant's file, relative to its crate's Cargo
 * workspace, written into `__supercov_strong_buffer_<key>`, and its index
 * given to `__supercov_strong_activate_<key>`. A mutant of no crate's (or
 * none) switches every crate's off.
 */
function activateWasm(instance) {
  const roots = wasmStrongRoots();
  const exports = instance && instance.exports;
  if (!roots || !exports || !exports.memory)
    return;
  const strong = strongState();
  let file = "";
  let index = BigInt.asUintN(64, BigInt(-1));
  for (const root of roots) {
    if (typeof strong.file === "string" && strong.index >= 0 && strong.file.startsWith(root)) {
      file = strong.file.slice(root.length);
      index = BigInt(strong.index);
      break;
    }
  }
  const bytes = new TextEncoder().encode(file);
  for (const name of Object.keys(exports)) {
    if (name.indexOf("__supercov_strong_activate_") !== 0)
      continue;
    const buffer = exports["__supercov_strong_buffer_" + name.slice("__supercov_strong_activate_".length)];
    if (typeof buffer !== "function" || bytes.length > 4096)
      continue;
    try {
      new Uint8Array(exports.memory.buffer, Number(buffer()), bytes.length).set(bytes);
      exports[name](bytes.length, index);
    } catch (e) {
    }
  }
}
/** Every instance the runtime remembers runs the active mutant. */
function activateWasmInstances() {
  const instances = runtimeGlobal.__supercovWasm;
  if (!instances || !wasmStrongRoots())
    return;
  for (const instance of instances)
    activateWasm(instance);
}
installWasmRegistry();
function wasmBase64(bytes) {
  if (typeof Buffer !== "undefined")
    return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
  let text = "";
  for (let index = 0; index < bytes.length; index += 32768)
    text += String.fromCharCode.apply(null, bytes.subarray(index, Math.min(bytes.length, index + 32768)));
  return btoa(text);
}
/** Each instrumented crate's region: its header and the pages a probe touched since the last take, then cleared. A region with nothing new is left out, but for the first take, which carries what `cfg!` said of the crate's gates. */
function takeWasmRegions() {
  const out = [];
  const instances = runtimeGlobal.__supercovWasm;
  if (!instances)
    return out;
  if (!runtimeGlobal.__supercovWasmTaken)
    runtimeGlobal.__supercovWasmTaken = new WeakSet();
  const seen = runtimeGlobal.__supercovWasmTaken;
  for (const instance of instances) {
    const exports = instance && instance.exports;
    if (!exports || !exports.memory)
      continue;
    for (const name of Object.keys(exports)) {
      if (name.indexOf(WASM_REGION_PREFIX) !== 0)
        continue;
      try {
        const crate = name.slice(WASM_REGION_PREFIX.length);
        const packed = BigInt.asUintN(64, BigInt(exports[name]()));
        const at = Number(packed >> BigInt(32));
        const length = Number(packed & BigInt(4294967295));
        if (!length)
          continue;
        const view = new DataView(exports.memory.buffer, at, length);
        const first = !seen.has(exports);
        if (!first && view.getUint32(40, true) === 0 && view.getUint32(44, true) === 0)
          continue;
        seen.add(exports);
        const bytes = new Uint8Array(exports.memory.buffer, at, length);
        const bodyAt = view.getUint32(32, true);
        const segments = [[0, wasmBase64(bytes.subarray(0, bodyAt))]];
        for (let page = 0; bodyAt + page * 4096 < length; page++) {
          if (bytes[128 + (page >> 3)] & 1 << (page & 7)) {
            const from = bodyAt + page * 4096;
            segments.push([from, wasmBase64(bytes.subarray(from, Math.min(length, from + 4096)))]);
          }
        }
        out.push([crate, length, segments]);
        const clear = exports["__supercov_clear_" + crate];
        if (typeof clear === "function")
          clear();
      } catch (e) {
      }
    }
  }
  return out;
}
/** Write a take, owned by an attempt or by no test, where the Rust run reads it. */
function appendWasmRecord(attemptId, regions) {
  if (isBrowser || !regions || regions.length === 0)
    return;
  const fs = getFs();
  if (!fs)
    return;
  try {
    const directory = configuredServerEvidenceRoot() + "/wasm";
    makeEvidenceDirectory(fs, directory);
    if (!state.wasmFile)
      state.wasmFile = directory + "/" + process.pid + "-" + Math.random().toString(36).slice(2) + ".jsonl";
    fs.appendFileSync(state.wasmFile, JSON.stringify({ owner: attemptId || null, regions }) + "\n");
  } catch (e) {
  }
}
/** The test whose wasm work is being recorded changes: what was recorded until now is the previous owner's. */
function switchWasmOwner(scope) {
  if (!runtimeGlobal.__SUPERCOV_WASM_REGISTRY__ || isBrowser)
    return;
  const owner = state.wasmOwner || null;
  state.wasmOwner = scope && scope.attemptId ? scope.attemptId : null;
  appendWasmRecord(owner, takeWasmRegions());
}
if (!isBrowser) {
  const flushers = (_a7 = runtimeGlobal.__SUPERCOV_BUFFER_FLUSHERS__) != null ? _a7 : /* @__PURE__ */ new Set();
  runtimeGlobal.__SUPERCOV_BUFFER_FLUSHERS__ = flushers;
  flushers.add(flushAllBufferedServerEvidence);
  flushers.add(function() {
    switchWasmOwner(void 0);
  });
  if (!runtimeGlobal.__SUPERCOV_BUFFER_EXIT_INSTALLED__) {
    flushOnTermination(() => {
      var _a8;
      for (const flush of (_a8 = runtimeGlobal.__SUPERCOV_BUFFER_FLUSHERS__) != null ? _a8 : [])
        flush();
    });
    runtimeGlobal.__SUPERCOV_BUFFER_EXIT_INSTALLED__ = true;
  }
}
function serverTransportError(runId, cause) {
  const detail = cause instanceof Error ? cause.message : String(cause);
  const failure = new Error(`Supercov could not persist coverage evidence for run ${runId}: ${detail}`);
  failure.code = "SUPERCOV_EVIDENCE_TRANSPORT_FAILED";
  failure.cause = cause;
  return failure;
}
// A parent may finish the request and stop its forked worker as soon
// as it receives a reply, before the queued microtask runs. Publish the
// worker's pending records before IPC makes its work visible.
if (!isBrowser && typeof process !== "undefined" && typeof process.send === "function") {
  process.send = new Proxy(process.send, {
    apply(send, receiver, args) {
      flushJournals();
      return Reflect.apply(send, receiver, args);
    }
  });
}
function flushJournals() {
  for (const log of state.pendingLogs) {
    state.pendingLogs.delete(log);
    writeLog(log);
  }
}
// An attempt's file, appended to through a descriptor kept open: opening
// and closing it for every turn's lines was most of what a server's first
// hits cost (a Next server renders a page over hundreds of turns). The bytes
// and their order are the same. A file removed since it was opened -- a
// test's fixture clears its attempt's file before the test starts -- is
// opened again, so nothing is written where no one reads it; a descriptor
// that fails is opened again once. Windows cannot remove a file a process
// holds open, so there it is closed after each turn's lines.
var ATTEMPT_DESCRIPTORS_KEPT = 32;
function appendAttemptLines(fs, log, text) {
  const { directory, path } = log.location;
  if (!state.createdEvidenceDirectories.has(directory)) {
    makeEvidenceDirectory(fs, directory);
    state.createdEvidenceDirectories.add(directory);
  }
  const descriptors = state.attemptDescriptors || (state.attemptDescriptors = /* @__PURE__ */ new Map());
  let descriptor = descriptors.get(path);
  if (descriptor !== void 0) {
    if (descriptorLinked(fs, descriptor)) {
      try {
        writeAllSync(fs, descriptor, capturedBuffer.from(text));
        return;
      } catch (e) {
      }
    }
    closeAttemptDescriptor(fs, path);
  }
  descriptor = fs.openSync(path, "a");
  // The oldest attempt's file is closed once a server holds more than a few:
  // its test has ended, and what comes later for it opens it again.
  if (descriptors.size >= ATTEMPT_DESCRIPTORS_KEPT)
    closeAttemptDescriptor(fs, descriptors.keys().next().value);
  descriptors.set(path, descriptor);
  try {
    // The header, in each file this process writes to: one cleared since had
    // the first.
    const headed = state.headedAttempts || (state.headedAttempts = /* @__PURE__ */ new Set());
    const header = headed.has(path) && fs.fstatSync(descriptor).size !== 0 ? "" : stringify({ type: "values", scope: log.scope }) + "\n";
    headed.add(path);
    writeAllSync(fs, descriptor, capturedBuffer.from(header + text));
  } finally {
    if (process.platform === "win32")
      closeAttemptDescriptor(fs, path);
  }
}
function descriptorLinked(fs, descriptor) {
  try {
    return fs.fstatSync(descriptor).nlink > 0;
  } catch (e) {
    return false;
  }
}
function closeAttemptDescriptor(fs, path) {
  const descriptor = state.attemptDescriptors.get(path);
  state.attemptDescriptors.delete(path);
  try {
    fs.closeSync(descriptor);
  } catch (e) {
  }
}
function writeAllSync(fs, descriptor, bytes) {
  for (let written = 0; written < bytes.length; )
    written += fs.writeSync(descriptor, bytes, written, bytes.length - written);
}
// A journal is written once per event-loop turn, and on exit and the
// terminating signals. Written one by one, a test's first hits cost lru-cache's
// 10 ms TTL test a write and a stat for each of the 132 in its window, and the
// test missed its deadline under load. A process killed in the middle of a turn
// loses that turn's records.
function awaitFlush(log) {
  state.pendingLogs.add(log);
  scheduleServerFlush();
}
function scheduleServerFlush() {
  if (!state.serverExitHookInstalled && typeof process !== "undefined") {
    state.serverExitHookInstalled = true;
    try {
      flushOnTermination(flushJournals);
    } catch (e) {
    }
  }
  // One synchronous write per event-loop turn instead of one per probe: a
  // request handler's burst of first-touch records becomes a single append
  // that is still on disk before the process yields past this turn.
  if (!state.serverFlushScheduled) {
    state.serverFlushScheduled = true;
    holdSignals();
    queueMicrotask(() => {
      state.serverFlushScheduled = false;
      flushJournals();
    });
  }
}
// An attempt's key, made once per scope object: a request's scope is one
// object for all of the request's records.
var attemptKeys = /* @__PURE__ */ new WeakMap();
function cachedAttemptKey(scope) {
  let key = attemptKeys.get(scope);
  if (key === void 0) {
    key = attemptKey(scope);
    attemptKeys.set(scope, key);
  }
  return key;
}
// The context a parent process gave this one, in SUPERCOV_CONTEXT: read on
// every first hit, and fixed for the process's life. Supercov only ever gives
// it to a child, at spawn, so it is read once per environment object: a
// read of process.env, an interceptor, on every first hit of a large suite's
// tests was the runtime's largest cost. A suite that swaps process.env for
// another object is read again.
var decodedEnvironmentCarrier = { env: void 0, context: void 0 };
function environmentRequestContext() {
  if (isBrowser || typeof process === "undefined")
    return void 0;
  const env = process.env;
  if (env === decodedEnvironmentCarrier.env)
    return decodedEnvironmentCarrier.context;
  const carrier = decodeCoverageCarrier(env[COVERAGE_CARRIER_ENV]);
  const context = carrier ? contextOf(carrier) : void 0;
  decodedEnvironmentCarrier = { env, context };
  return context;
}
function carriedRequestContext() {
  const stored = serverPhaseStorage == null ? void 0 : serverPhaseStorage.getStore();
  if (stored !== void 0) {
    if ((stored.scope || stored.phaseId) && !answered(stored))
      return stored;
    return void 0;
  }
  const environment = environmentRequestContext();
  if ((environment == null ? void 0 : environment.scope) || (environment == null ? void 0 : environment.phaseId))
    return environment;
}
function currentRequestContext() {
  const carried = carriedRequestContext();
  if (carried)
    return carried;
  return runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ ? { scope: runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ } : {};
}
function activateCoverageScope(scope) {
  switchWasmOwner(scope);
  if (scope)
    runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ = scope;
  else
    runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__ = void 0;
  // What carries no test is this one's from now on, and what does stays its
  // own: the running code can be either.
  renewEpochs();
  activateProbeV2Context(runningContext());
}
function coverageCarrier() {
  const context = currentRequestContext();
  return { version: 1, ...contextOf(context) };
}
function withCoverageCarrier(carrier, callback) {
  const decoded = typeof carrier === "string" ? decodeCoverageCarrier(carrier) : carrier;
  if (!serverPhaseStorage || !decoded)
    return callback();
  const context = contextOf(decoded);
  return serverPhaseStorage.run(context, () => withProbeV2Context(context, callback));
}
function assertionPhaseState(scope) {
  const key = attemptKey(scope);
  const existing = state.assertionPhases.get(key);
  if (existing) {
    if (existing.phaseIds == null)
      existing.phaseIds = new Set(existing.phases.filter(phase => phase.kind === "assertion").map(phase => phase.id));
    return existing;
  }
  const created = { counter: 0, phases: [], phaseIds: new Set() };
  state.assertionPhases.set(key, created);
  return created;
}
function openAssertionPhase(attempt, scope, operation, source) {
  const phase = {
    id: `${scope.attemptId}:assertion:${++attempt.counter}`,
    kind: "assertion",
    operation,
    ...(source ? { source } : {}),
    startedAtMs: Date.now()
  };
  attempt.phases.push(phase);
  attempt.phaseIds.add(phase.id);
  return phase;
}
function finishAssertionPhase(phase, error) {
  phase.endedAtMs = Date.now();
  phase.status = error === void 0 ? "passed" : "failed";
  if (error !== void 0)
    phase.error = error instanceof Error ? error.message : String(error);
}

const INSTRUMENTATION_FRAME = /[\\/]\.supercov[\\/](?:node_modules[\\/])?(?:playwright|nodeTest|vitest|own|runtime|launchSupervisor|nodeAssert|nodeAssertStrict|nodeAssertAdapter|register|processStart|moduleHooks)\.[cm]?js(?::|\))/u;
// A lexical wrapper runs the assertion in a function of its own, so its
// stack had two frames where the author wrote one: the function Supercov
// added, at the assertion, and below the runtime's frames the function the
// author wrote, at the wrapper. Vitest printed both, `:12:35` and `:12:1`.
// They are one frame again: the author's function, where the assertion is.
//
// The runtime's frames are not always one run. `node:assert` called through
// its module is wrapped a second time, so an assertion that fails there has
// frames of the runtime above the added function too, and Node's own frame
// for `AsyncLocalStorage.run` lies among those below it: Mocha printed the
// added function, that frame and the author's function, three for one.
const NODE_FRAME = /^\s*at .*\(?node:internal\//u;
const CARRIER_FRAME = /^\s*at AsyncLocalStorage\.run \(node:internal\//u;
// An error keeps as many frames as `Error.stackTraceLimit` says, ten unless
// someone changed it, counted from where it was made. The runtime's frames
// were counted among them, so the author's own fell off the end: a failed
// `node:assert` under node:test kept the function Supercov added and lost
// the test's, and a test's stack lost the runner's frames below it. While
// the runtime's frames are on the stack there is room for them, and what is
// left when they are taken out is cut to the length the author asked for.
const OWN_ROOM = 24;
function withStackRoom(callback) {
  const limit = Error.stackTraceLimit;
  if (typeof limit !== "number" || !Number.isFinite(limit) || limit <= 0)
    return callback();
  Error.stackTraceLimit = limit + OWN_ROOM;
  try {
    return callback();
  } finally {
    // Unless the code it ran set a limit of its own.
    if (Error.stackTraceLimit === limit + OWN_ROOM)
      Error.stackTraceLimit = limit;
  }
}
function withinStackLimit(lines) {
  const limit = Error.stackTraceLimit;
  if (typeof limit !== "number" || !Number.isFinite(limit) || limit < 0)
    return lines;
  let frames = 0;
  return lines.filter((line) => !/^\s*at /.test(line) || ++frames <= limit);
}
function cleanInstrumentationStack(error, lexical = false) {
  if (!error || typeof error !== "object" || typeof error.stack !== "string")
    return error;
  const lines = error.stack.split("\n");
  const hidden = lines.map((line, index) => index > 0 && INSTRUMENTATION_FRAME.test(line));
  if (!hidden.includes(true))
    return error;
  const frame = /^(\s*at (?:async )?)(?:(.*?) \()?(.*?:\d+:\d+)\)?$/;
  const file = (location) => location.replace(/:\d+:\d+$/, "");
  // The function Supercov added is the frame above a run of the runtime's
  // that ends at a frame of the same file: the author's.
  let merged;
  let at = -1;
  for (let start = 2; lexical && !merged && start < lines.length; start += 1) {
    if (!hidden[start] || hidden[start - 1])
      continue;
    let last = start;
    for (let index = start; index < lines.length && (hidden[index] || NODE_FRAME.test(lines[index])); index += 1) {
      if (hidden[index])
        last = index;
    }
    const added = frame.exec(lines[start - 1]);
    const written = last + 1 < lines.length ? frame.exec(lines[last + 1]) : null;
    // Both are frames of the author's file, or the error is another's. A name
    // on the added one comes from a source map (Jest names a frame by what is
    // called at its position), and it is the name the author's line would
    // have; the function Supercov added has none of its own.
    if (added && written && file(added[3]) === file(written[3])) {
      const named = added[2] !== void 0 && added[2] !== "<anonymous>";
      at = start - 1;
      merged = {
        last: last + 1,
        text: named || written[2] === void 0 ? lines[at] : `${written[1]}${written[2]} (${added[3]})`
      };
    }
    start = last;
  }
  const visible = lines.flatMap((line, index) => {
    if (merged && index === at)
      return [merged.text];
    if (merged && index > at && index <= merged.last)
      return [];
    // Node's frame for running code under Supercov goes with the runtime's
    // frames around it.
    if (CARRIER_FRAME.test(line) && (hidden[index - 1] || hidden[index + 1]))
      return [];
    return hidden[index] ? [] : [line];
  });
  try {
    error.stack = withinStackLimit(visible).join("\n");
  } catch (e) {
  }
  return error;
}
function withNodeAssertionPhase(operation, source, callback) {
  var _a8;
  const lexical = typeof source === "string";
  const context = currentRequestContext();
  const scope = context.scope;
  // No test is known to be running: a runner Supercov has no adapter in, such
  // as Jest started from another tool's process. The assertion still fails
  // with the frames its author would see.
  if (!scope) {
    // An adapter that makes such an assertion a test's (a node:test file's
    // top level) is told, and the assertion runs as it would have.
    const unscoped = runtimeGlobal.__SUPERCOV_UNSCOPED_ASSERTION__;
    if (typeof unscoped === "function")
      unscoped();
    try {
      return withStackRoom(callback);
    } catch (error) {
      throw cleanInstrumentationStack(error, lexical);
    }
  }
  // A lexically instrumented occurrence is an authored assertion site in its
  // own right, even when it runs inside another assertion's callback: the
  // validator passed to assert.throws is the ordinary case, and its inner
  // assertions are what claim *what* the error says. Skipping every nested
  // phase left those with no passing occurrence, so they could never earn
  // credit however carefully they were mapped.
  //
  // What must still be skipped is the same call seen twice -- the module proxy
  // firing inside the lexical wrapper. That path has no lexical source and
  // arrives as a lazy stack fallback, so the shape of `source` tells them
  // apart without comparing coordinates the transform has moved.
  const nested = context.phaseId && assertionPhaseState(scope).phaseIds.has(context.phaseId);
  if (nested && typeof source !== "string")
    return callback();
  // A lexical occurrence already identifies its source. Stack fallback is lazy
  // and qualified so transformed coordinates cannot impersonate original ones.
  if (typeof source === "function")
    source = source();
  const bridged = (_a8 = runtimeGlobal.__SUPERCOV_ASSERTION_PHASE_BRIDGE__) == null ? void 0 : _a8.call(runtimeGlobal, operation, source, callback);
  if (bridged == null ? void 0 : bridged.handled)
    return bridged.value;
  const attempt = assertionPhaseState(scope);
  const phase = openAssertionPhase(attempt, scope, operation, source);
  const phaseObserver = runtimeGlobal.__SUPERCOV_ASSERTION_PHASE_STARTED__;
  if (phaseObserver) phaseObserver(scope, phase);
  try {
    const result = withStackRoom(() => withCoverageCarrier({ version: 1, scope, phaseId: phase.id }, callback));
    if (result && typeof result.then === "function")
      return Promise.resolve(result).then((value) => {
        finishAssertionPhase(phase);
        return value;
      }, (error) => {
        finishAssertionPhase(phase, error);
        throw cleanInstrumentationStack(error, lexical);
      });
    finishAssertionPhase(phase);
    return result;
  } catch (error) {
    finishAssertionPhase(phase, error);
    throw cleanInstrumentationStack(error, lexical);
  }
}
// Callee binding preserves receiver, getter/evaluation order, spreads and the
// original await/yield placement. Only the matcher call opens the phase.
function bindNodeAssertionPhase(operation, source, target, property = null) {
  const callback = property === null ? target : target[property];
  const receiver = property === null ? undefined : target;
  return (...args) => withNodeAssertionPhase(operation, source, () => Reflect.apply(callback, receiver, args));
}
// withCoverageCarrier for code that runs in place rather than in a callback:
// the carrier holds until the returned function restores what it replaced.
// Opened and restored within one synchronous run, it is what run() does.
function enterCoverageCarrier(carrier) {
  if (!serverPhaseStorage)
    return () => {
    };
  // An in-place assertion can start async work before registration too.
  installProbeV2AsyncHook();
  const previousStore = serverPhaseStorage.getStore();
  const previousEpoch = state.probeV2Clock.e;
  const generation = state.probeV2EpochGeneration;
  const fast = state.probeV2Clock.fast;
  const context = contextOf(carrier);
  serverPhaseStorage.enterWith(context);
  if (fast)
    activateProbeV2Context(context);
  return () => {
    serverPhaseStorage.enterWith(previousStore);
    if (fast)
      state.probeV2Clock.e = generation === state.probeV2EpochGeneration ? previousEpoch : Number.NaN;
  };
}
var inertAssertionPhase = { close: (value) => value, fail: (error) => error };
// The phase withNodeAssertionPhase runs its callback in, opened before a
// TypeScript assertion's operands and closed after its call. The rewrite calls
// the assertion in place because TypeScript narrows nothing into a callback:
// `prior < id` under `if (prior !== undefined)`, an evolving `const ids = []`
// and an `asserts` signature all failed to typecheck once wrapped in one.
function openNodeAssertionPhase(operation, source) {
  var _a8;
  const context = currentRequestContext();
  const scope = context.scope;
  if (!scope)
    return inertAssertionPhase;
  const nested = context.phaseId && assertionPhaseState(scope).phaseIds.has(context.phaseId);
  if (nested && typeof source !== "string")
    return inertAssertionPhase;
  if (typeof source === "function")
    source = source();
  let carrier;
  let finish;
  let release;
  const bridged = (_a8 = runtimeGlobal.__SUPERCOV_ASSERTION_PHASE_OPENER__) == null ? void 0 : _a8.call(runtimeGlobal, operation, source);
  if (bridged) {
    ({ carrier, finish, release } = bridged);
  } else {
    const attempt = assertionPhaseState(scope);
    const phase = openAssertionPhase(attempt, scope, operation, source);
    const phaseObserver = runtimeGlobal.__SUPERCOV_ASSERTION_PHASE_STARTED__;
    if (phaseObserver) phaseObserver(scope, phase);
    carrier = { version: 1, scope, phaseId: phase.id };
    finish = (error) => finishAssertionPhase(phase, error);
  }
  const restore = enterCoverageCarrier(carrier);
  let open = true;
  const settle = () => {
    if (!open)
      return false;
    open = false;
    restore();
    release == null ? void 0 : release();
    return true;
  };
  return {
    close(value) {
      if (!settle())
        return value;
      if (value && typeof value.then === "function")
        return Promise.resolve(value).then((resolved) => {
          finish();
          return resolved;
        }, (error) => {
          finish(error);
          throw cleanInstrumentationStack(error);
        });
      finish();
      return value;
    },
    fail(error) {
      if (settle())
        finish(error);
      return cleanInstrumentationStack(error);
    }
  };
}
function takeNodeAssertionPhases(scope) {
  var _a8, _b;
  const key = attemptKey(scope);
  const phases = (_b = (_a8 = state.assertionPhases.get(key)) == null ? void 0 : _a8.phases) != null ? _b : [];
  state.assertionPhases.delete(key);
  return phases;
}
function bindCoverageContext(callback, carrier = coverageCarrier()) {
  return function boundCoverageContext(...args) {
    return withCoverageCarrier(carrier, () => Reflect.apply(callback, this, args));
  };
}
function coverageContextHeaders() {
  const context = currentRequestContext();
  if (!context.scope)
    return {};
  return {
    [COVERAGE_SCOPE_HEADER]: encodeCoverageScope(context.scope),
    ...(context.phaseId ? { [COVERAGE_PHASE_HEADER]: context.phaseId } : {})
  };
}
function coverageContextEnvironment() {
  return { [COVERAGE_CARRIER_ENV]: encodeCoverageCarrier(coverageCarrier()) };
}
function installServerFetchPropagation() {
  if (isBrowser || runtimeGlobal.__SUPERCOV_FETCH_PATCHED__ || typeof globalThis.fetch !== "function")
    return;
  const originalFetch = globalThis.fetch.bind(globalThis);
  globalThis.fetch = ((input, init) => {
    var _a8;
    const coverage = coverageContextHeaders();
    if (Object.keys(coverage).length === 0)
      return originalFetch(input, init);
    const headers = new Headers((_a8 = init == null ? void 0 : init.headers) != null ? _a8 : input instanceof Request ? input.headers : void 0);
    for (const [name, value] of Object.entries(coverage))
      headers.set(name, value);
    return originalFetch(input, { ...init, headers });
  });
  runtimeGlobal.__SUPERCOV_FETCH_PATCHED__ = true;
}
installServerFetchPropagation();
// util.promisify(exec) and util.promisify(execFile) resolve { stdout, stderr }
// through a function Node keeps on the original, and that function calls the
// original. A wrapper carries its own, which calls the wrapper, or a promisified
// call resolves the bare stdout string and skips the wrapper.
const promisifyCustom = Symbol.for("nodejs.util.promisify.custom");
function keepPromisifiedShape(original, wrapper) {
  if (typeof original[promisifyCustom] !== "function")
    return wrapper;
  Object.defineProperty(wrapper, promisifyCustom, {
    configurable: true,
    value: (...args) => {
      let settle, reject;
      const promise = new Promise((ok, fail) => {
        settle = ok;
        reject = fail;
      });
      promise.child = wrapper(...args, (error, stdout, stderr) => {
        if (error !== null) {
          error.stdout = stdout;
          error.stderr = stderr;
          reject(error);
        } else
          settle({ stdout, stderr });
      });
      return promise;
    }
  });
  return wrapper;
}
function installServerChildPropagation() {
  if (isBrowser || runtimeGlobal.__SUPERCOV_CHILD_PATCHED__ || typeof process === "undefined")
    return;
  // The preload changes a built-in module when the program first asks for it
  // (processStart.cjs).
  const onBuiltin = process[Symbol.for("supercov.onBuiltin")];
  if (onBuiltin)
    onBuiltin("child_process", propagateToChildren);
  else {
    const child = nodeModule("node:child_process");
    if (!child)
      return;
    propagateToChildren(child);
    nodeModule("node:module").syncBuiltinESMExports();
  }
  runtimeGlobal.__SUPERCOV_CHILD_PATCHED__ = true;
}
function propagateToChildren(child) {
  // (file, args?, options?, callback?): options follow an argument list, or an
  // explicit null or undefined in its place. exec itself calls execFile as
  // (file, options, callback), and that object is the options, not a list.
  const optionIndex = (method, args) => {
    if (method === "spawn" || method === "spawnSync" || method === "fork" || method === "execFile" || method === "execFileSync")
      return Array.isArray(args[1]) || args[1] == null && args.length > 2 ? 2 : 1;
    return 1;
  };
  for (const method of [
    "exec",
    "execFile",
    "execFileSync",
    "execSync",
    "fork",
    "spawn",
    "spawnSync"
  ]) {
    const original = child[method];
    if (typeof original !== "function")
      continue;
    child[method] = keepPromisifiedShape(original, function(...args) {
      var _a9;
      const index = optionIndex(method, args);
      const existing = args[index] && typeof args[index] === "object" ? args[index] : {};
      // An env the caller passed is the child's whole environment -- execa's
      // extendEnv: false keeps the parent's CI out of chalk's fixtures -- so
      // only the carrier joins it. Without one, the child inherits ours.
      const options = {
        ...existing,
        env: { ...((_a9 = existing.env) != null ? _a9 : process.env), ...coverageContextEnvironment() }
      };
      const scoped = [...args];
      if (typeof scoped[index] === "function")
        scoped.splice(index, 0, options);
      else
        scoped[index] = options;
      return Reflect.apply(original, child, scoped);
    });
  }
}
installServerChildPropagation();
/**
 * Phase ids are minted as `<attemptId>:phase:<n>`, so a phase can be checked
 * against the attempt it claims to belong to without a lookup.
 */
function phaseBelongsToAttempt(phaseId, attemptId) {
  return typeof phaseId === "string" && typeof attemptId === "string" && attemptId.length > 0 && phaseId.startsWith(`${attemptId}:`);
}
function currentPhaseId(context) {
  if (runtimeGlobal.__SUPERCOV_PHASE_ID__)
    return runtimeGlobal.__SUPERCOV_PHASE_ID__;
  if (!isBrowser) {
    // Async work an earlier test started -- a stream, a socket, a timer --
    // keeps that test's context and can run after the next test has begun.
    // Its phase belongs to the earlier attempt, and tagging this test's
    // evidence with it made the whole run unreadable ("unknown frontend phase
    // reference"): axios's HTTP/2 upload tests did it three times in 2,201.
    // Where the process knows which test is running, only that test's phases
    // are honoured; a server process, which learns its test from the request,
    // keeps the carried phase.
    // The fallback active scope carries no phase. A hit outside a request
    // need not build a context object just to read an absent field.
    if (!context)
      return void 0;
    const active = runtimeGlobal.__SUPERCOV_ACTIVE_SCOPE__;
    if (context.phaseId && active && !phaseBelongsToAttempt(context.phaseId, active.attemptId))
      return void 0;
    return context.phaseId;
  }
  try {
    // The stored phase is per origin, so in a browser context that outlives
    // its test (a persistent profile shared by a whole worker) it still holds
    // the previous test's last phase when the next test's document loads. A
    // phase from another attempt would tag this test's evidence with a phase
    // it never reported, which the archive rightly rejects; only a phase of
    // the current attempt is honoured.
    const local = localStorage.getItem(phaseStorageKey);
    const attemptId = runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__ != null ? runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__ : testId;
    if (local && phaseBelongsToAttempt(local, attemptId))
      return local;
    return void 0;
  } catch (e) {
    return void 0;
  }
}
function requestHeaders(value) {
  if (!value || typeof value !== "object")
    return void 0;
  const directHeaders = value.headers;
  const request = directHeaders && typeof directHeaders === "object" ? value : value.request;
  if (!request || typeof request !== "object")
    return void 0;
  const headers = request.headers;
  if (!headers || typeof headers !== "object")
    return void 0;
  const get = headers.get;
  if (typeof get === "function")
    return {
      get(name) {
        return Reflect.apply(get, headers, [name]);
      }
    };
  const values = headers;
  return Object.keys(values).length > 0 ? {
    get(name) {
      var _a8;
      return (_a8 = values[name]) != null ? _a8 : values[name.toLowerCase()];
    }
  } : void 0;
}
function requestCoverageContext(value) {
  var _a8, _b;
  const headers = requestHeaders(value);
  if (!headers)
    return void 0;
  const rawCookie = headers.get("cookie");
  const cookies = /* @__PURE__ */ new Map();
  if (typeof rawCookie === "string") {
    for (const part of rawCookie.split(";")) {
      const separator = part.indexOf("=");
      if (separator < 0)
        continue;
      const name = part.slice(0, separator).trim();
      const encoded = part.slice(separator + 1).trim();
      try {
        cookies.set(name, decodeURIComponent(encoded));
      } catch (e) {
      }
    }
  }
  // A frame of the app on another of its hosts carries only the cookies
  // made to cross sites.
  const encodedScope = (_a8 = headers.get(COVERAGE_SCOPE_HEADER)) != null ? _a8 : cookies.has(COVERAGE_SCOPE_COOKIE) ? cookies.get(COVERAGE_SCOPE_COOKIE) : cookies.get(COVERAGE_SCOPE_SITE_COOKIE);
  const rawPhaseId = (_b = headers.get(COVERAGE_PHASE_HEADER)) != null ? _b : cookies.has(COVERAGE_PHASE_COOKIE) ? cookies.get(COVERAGE_PHASE_COOKIE) : cookies.get(COVERAGE_PHASE_SITE_COOKIE);
  const scope = decodeCoverageScope(typeof encodedScope === "string" ? encodedScope : void 0);
  // The phase cookie outlives a test in a shared browser context just like
  // the stored phase does (see currentPhaseId); a request carrying a scope
  // and a phase from different attempts keeps the scope and drops the phase.
  const phaseId = typeof rawPhaseId === "string" && rawPhaseId.length > 0 && (!scope || phaseBelongsToAttempt(rawPhaseId, scope.attemptId)) ? rawPhaseId : void 0;
  return contextOf({ scope, phaseId });
}
// Keep connection ownership on the emitter, without changing listener
// identity (removeListener/off and once still see the original callbacks).
if (runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__ == null)
  runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__ = new Map();
const emitterContextMaps = runtimeGlobal.__SUPERCOV_EMITTER_CONTEXT_MAPS__;
const emitterCoverageContexts = emitterContextMaps.get(runtimeInstance) || new WeakMap();
emitterContextMaps.set(runtimeInstance, emitterCoverageContexts);
// The listeners of `emitter` run in `context` from here on.
function carryContext(emitter, context) {
  const { patchEmit } = emitterCoverageContexts;
  if (patchEmit) patchEmit();
  emitterCoverageContexts.set(emitter, context);
}
if (runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__ == null)
  runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__ = new Set();
const patchedEmitterInstances = runtimeGlobal.__SUPERCOV_EMITTER_PATCHED_INSTANCES__;
// Which tests this process served, and when it served a request that named
// none, in the file `register.mjs` named for it: the project files it loaded
// and read are reached by those tests, and a change to one is a change for
// them alone (`tests affected`, `merge`). Its CommonJS modules are noted
// here, once each, as requests come; the loader notes its ES modules.
var supportNoted = { served: new Set(), modules: new Set(), lastUnscoped: 0 };
function noteSupport(scope) {
  const file = typeof process !== "undefined" && process.env ? process.env.__SUPERCOV_SUPPORT_FILE : void 0;
  if (!file)
    return;
  const fs = getFs();
  if (!fs)
    return;
  const lines = [];
  if (scope) {
    if (!supportNoted.served.has(scope.testId)) {
      supportNoted.served.add(scope.testId);
      lines.push({ served: scope.testId });
    }
  } else {
    const now = Date.now();
    if (now - supportNoted.lastUnscoped >= 5) {
      supportNoted.lastUnscoped = now;
      lines.push({ unscoped: now });
    }
  }
  try {
    const moduleBuiltin = nodeModule("node:module");
    const cache = moduleBuiltin && moduleBuiltin._cache;
    const root = process.env.SUPERCOV_PROJECT_ROOT;
    // The in-thread module hooks count every load (moduleHooks.cjs): a
    // cache nothing was loaded into since the last request holds nothing
    // new. Listing a Next server's thousands of keys on every request was
    // the most of its time any of Supercov's code took. Without the count
    // (off-thread hooks), every request looks.
    const loads = runtimeGlobal.__SUPERCOV_MODULE_LOADS__;
    const unchanged = typeof loads === "number" && loads === supportNoted.loads;
    supportNoted.loads = loads;
    if (cache && root && !unchanged) {
      for (const name of Object.keys(cache)) {
        // Each is looked at once, whether it is noted or not.
        if (supportNoted.modules.has(name))
          continue;
        supportNoted.modules.add(name);
        // The copy lives under `.supercov/`: the project root decides.
        const inside = name.indexOf(root) === 0 ? name.slice(root.length).replace(/^[\\/]/, "") : "";
        if (inside === "" || /^\.supercov[\\/]/.test(inside) || /(?:^|[\\/])node_modules[\\/]/.test(inside))
          continue;
        lines.push({ loaded: name });
      }
    }
  } catch (e) {
  }
  if (lines.length === 0)
    return;
  try {
    fs.appendFileSync(file, lines.map((line) => JSON.stringify(line)).join("\n") + "\n");
  } catch (e) {
  }
}
function installNodeRequestPropagation() {
  if (isBrowser || patchedEmitterInstances.has(runtimeInstance) || typeof process === "undefined") return;
  const events = nodeModule("node:events");
  const EventEmitter = events && events.EventEmitter;
  // Install both hooks before application code loads, but only initialize
  // the HTTP and TLS stacks in workers that actually emit requests.
  let Server, SecureServer;
  const isServer = (emitter) => {
    if (!Server) {
      const module = nodeModule("node:http");
      Server = module && module.Server;
    }
    if (Server && emitter instanceof Server) return true;
    if (!SecureServer) {
      const module = nodeModule("node:https");
      SecureServer = module && module.Server;
    }
    return SecureServer && emitter instanceof SecureServer;
  };
  if (!EventEmitter) return;
  // The test a request is for, worked out once, from whichever sees it first.
  const requestContexts = new WeakMap();
  const owningRequest = (server, request, response) => {
    if (requestContexts.has(request))
      return requestContexts.get(request);
    let context = emitterCoverageContexts.get(server);
    // HTTP headers establish ownership even when Express/SDK listeners and
    // the server process were created by a shared before hook.
    const incoming = requestCoverageContext(request);
    noteSupport(incoming && incoming.scope);
    if (incoming) context = incoming.scope ? incoming : context != null ? context : currentRequestContext();
    if (incoming && incoming.scope)
      noteServedAttempt(incoming.scope);
    // A request that names no test, to a server no test owns, is numbered:
    // the report credits its work to the test running when it came.
    if (incoming && serverPhaseStorage && !(context && (context.scope || context.phaseId)))
      context = { request: nextUnscopedRequest() };
    // Until its response has finished.
    if (incoming && context && request && typeof request === "object" && response && typeof response.once === "function")
      context = { ...context, [REQUEST_LIFETIME]: requestLifetime(request, response) };
    // Node emits a request's body and its response's events outside the
    // handler's context, so a handler that reads the body -- `req.on('end')`
    // -- ran as no test's. The request and response carry it with them.
    if (incoming && context) {
      for (const emitter of [request, response]) {
        if (emitter && typeof emitter === "object" && typeof emitter.emit === "function")
          carryContext(emitter, context);
      }
    }
    if (request && typeof request === "object")
      requestContexts.set(request, incoming ? context : void 0);
    return incoming ? context : void 0;
  };
  // Node publishes every request here before it emits it. An `emit` of the
  // server's own, defined before this patch by a preload that called the
  // emit it found, hid every request from the patch below, and what ran on
  // the request's events -- a page rendered as the response went out --
  // was credited to no test. Nothing hides this channel.
  try {
    const channels = nodeModule("node:diagnostics_channel");
    if (channels && typeof channels.subscribe === "function")
      channels.subscribe("http.server.request.start", (message) => {
        if (message && message.request)
          owningRequest(message.server, message.request, message.response);
      });
  } catch {}
  // Every event of a process went through this function, a test runner's own
  // among them, and most processes serve no request. It is put in place
  // before the program can make an HTTP server, or else before the first
  // emitter carries a context.
  let patched = false;
  const patchEmit = emitterCoverageContexts.patchEmit = () => {
    if (patched) return;
    patched = true;
    const original = EventEmitter.prototype.emit;
    EventEmitter.prototype.emit = function(event) {
      let context = emitterCoverageContexts.get(this);
      if ((event === "request" || event === "upgrade") && isServer(this)) {
        const owner = owningRequest(this, arguments[1], arguments[2]);
        if (owner) context = owner;
      }
      try {
        if (!context) return Reflect.apply(original, this, arguments);
        const invoke = () => Reflect.apply(original, this, arguments);
        if (context.request && !context.scope)
          return serverPhaseStorage.run(context, () => withProbeV2Context(context, invoke));
        return withCoverageCarrier({ version: 1, ...context }, invoke);
      } finally {
        if (event === "close") emitterCoverageContexts.delete(this);
      }
    };
  };
  const onBuiltin = process[Symbol.for("supercov.onBuiltin")];
  if (onBuiltin) {
    for (const name of ["http", "https", "_http_server"])
      onBuiltin(name, patchEmit);
  } else {
    patchEmit();
  }
  patchedEmitterInstances.add(runtimeInstance);
}
installNodeRequestPropagation();

// The context of a request this process is serving, made as it came in
// (`owningRequest`): it carries the request's lifetime.
function servedRequestContext(context) {
  return context !== void 0 && context[REQUEST_LIFETIME] !== void 0 ? context : void 0;
}
function withRequestPhase(handler, event) {
  if (!serverPhaseStorage)
    return handler;
  // A handler wrapped while a request was being served -- a route module a
  // framework loads on its first request, as Next.js does -- belongs to no
  // test: that request was one attempt's, and every later request naming no
  // test (a webhook from a mock) ran as that attempt's, in a strong pass with
  // its mutant rather than the one of the test that set the request off.
  const registeredContext = servedRequestContext(serverPhaseStorage.getStore()) ? {} : currentRequestContext();
  return function coverageRequestPhase(...args) {
    var _a8, _b;
    const requestContext = args.map((argument) => requestCoverageContext(argument)).find((context2) => context2 !== void 0);
    // An untagged request to a test-owned server must not erase that server's
    // owner. Shared servers have no captured test scope and stay unattributed.
    const inheritedContext = requestContext && requestContext.scope ? {} : registeredContext.scope ? registeredContext : requestContext === void 0 ? currentRequestContext() : {};
    const context = contextOf({
      scope: (_a8 = requestContext == null ? void 0 : requestContext.scope) != null ? _a8 : inheritedContext.scope,
      phaseId: (_b = requestContext == null ? void 0 : requestContext.phaseId) != null ? _b : inheritedContext.phaseId
    });
    if (requestContext !== void 0 && !context.scope)
      context.request = nextUnscopedRequest();
    let lifetime = requestContext !== void 0 ? args.map((argument) => argument && typeof argument === "object" ? argument[REQUEST_LIFETIME] : void 0).find((found) => found !== void 0) : void 0;
    // A framework's own request object -- the web `Request` a Next.js route
    // handler is given -- carries no lifetime, and work the handler left
    // running after the answer (`after()`) stayed the request's. The request
    // being served, whose context the handler is called in, has it.
    const served = servedRequestContext(serverPhaseStorage.getStore());
    if (lifetime === void 0 && requestContext !== void 0 && served !== void 0 && (context.scope ? served.scope !== void 0 && served.scope.attemptId === context.scope.attemptId : served.scope === void 0))
      lifetime = served[REQUEST_LIFETIME];
    if (lifetime !== void 0)
      context[REQUEST_LIFETIME] = lifetime;
    const invoke = () => {
      if (event === "connection" && context.scope && args[0] &&
          typeof args[0] === "object" && typeof args[0].emit === "function")
        carryContext(args[0], context);
      return Reflect.apply(handler, this, args);
    };
    return requestContext !== void 0 || context.scope || context.phaseId ? serverPhaseStorage.run(context, () => withProbeV2Context(context, invoke)) : invoke();
  };
}
// Whether a page already recorded `event`, recording it if not. Kept per
// phase, so a first hit looks up its id alone: one key joining the phase, the
// type and the id was built and hashed for every first hit of every test.
function eventSeen(seen, type, id, vector, phaseId, decisionKey) {
  const phase = phaseId != null ? phaseId : "unscoped";
  let keys = builtinMapGet.call(seen, phase);
  if (keys === void 0) {
    keys = /* @__PURE__ */ new Set();
    builtinMapSet.call(seen, phase, keys);
  }
  const key = type === "hit" ? id : `${type}\0${type === "decision" ? `${id}:${decisionKey === void 0 ? vectorKey(vector) : decisionKey}` : id}`;
  if (builtinSetHas.call(keys, key))
    return true;
  builtinSetAdd.call(keys, key);
  return false;
}
// The phase eventSeen keys an event under: an event object built without a
// falsy phase (hitEvent, decisionEvent) had none, which is "unscoped".
function phaseEventKey(phaseId) {
  return phaseId ? phaseId : void 0;
}
// An event's fields into the columns, unless it was recorded already; what
// hitEvent or decisionEvent would build of them is what coverageSnapshot
// gives back.
function recordEvent(into, type, id, vector, timestampMs, phaseId, environment, decisionKey) {
  if (eventSeen(into.eventKeys, type, id, vector, phaseEventKey(phaseId), decisionKey))
    return false;
  appendEvent(into.eventLog, type, id, vector, timestampMs, phaseId, environment);
  return true;
}
function appendEvent(log, type, id, vector, timestampMs, phaseId, environment) {
  log.type[log.type.length] = type;
  log.id[log.id.length] = id;
  log.vector[log.vector.length] = vector;
  log.timestampMs[log.timestampMs.length] = timestampMs;
  log.phaseId[log.phaseId.length] = phaseId;
  log.environment[log.environment.length] = environment;
}
function recordBrowserEvent(type, id, vector, timestampMs, phaseId, environment, decisionKey) {
  if (!recordEvent(state, type, id, vector, timestampMs, phaseId, environment, decisionKey))
    return false;
  workerEvidenceChanged();
  return true;
}
// A hit is recorded once per context, as a statement probe's is: selections,
// optional chains, defaults and loops reach here on every evaluation, and
// each built and serialized its record before the transport dropped it as a
// repeat.
function coverageHit(id) {
  const point = isBrowser ? pointSlot(state, id) : describedProbe(state.pointsById, id);
  // NaN where the clock does not say, which no recorded epoch equals.
  if (point.epoch === state.probeV2Clock.e)
    return;
  const epoch = contextEpoch();
  if (isBrowser)
    return recordPoint(point, epoch);
  if (point.epoch === epoch)
    return;
  point.epoch = epoch;
  if (point.probe === void 0)
    point.probe = { type: "hit", id };
  record(epoch, void 0, 0, point);
}
// A point's hit in a page.
function recordPoint(slot, epoch) {
  if (slot.epoch === epoch)
    return;
  slot.epoch = epoch;
  includePoint(state, slot);
  if (recordBrowserEvent("hit", slot.id, void 0, Date.now(), currentPhaseId(void 0), "browser"))
    persistBrowser();
}
// A first hit's event, built as one literal in the order the spread helpers
// gave its keys: they walked every key of three objects for each first hit
// of every statement in every test.
function hitEvent(id, timestampMs, phaseId, environment) {
  return phaseId ? { type: "hit", id, timestampMs, phaseId, environment } : { type: "hit", id, timestampMs, environment };
}
function decisionEvent(id, vector, timestampMs, phaseId, environment) {
  return phaseId ? { type: "decision", id, vector, timestampMs, phaseId, environment } : { type: "decision", id, vector, timestampMs, environment };
}
// A module carries the key of its table of ids, which the manifest holds, and
// how many points and decisions it numbers: evidence names a probe by the key
// and its place, `~p<key>.<place>` or `~d<key>.<place>`, and the report reads
// the id there. A place whose id an earlier place has is named as that one,
// as it was one id: a selection's two short outcomes are one point. Each
// place's first, plus one; zero where it is its own.
function firstPlaces(count, repeated) {
  const firsts = new Uint32Array(count);
  for (let index = 0; repeated && index + 1 < repeated.length; index += 2)
    firsts[repeated[index]] = repeated[index + 1] + 1;
  return firsts;
}
function firstPlace(firsts, place) {
  return firsts[place] === 0 ? place : firsts[place] - 1;
}
// A key is of a module's file and all its ids. A program can write another
// version of the file whose decisions are in the same places.
function sameWidths(known, widths) {
  let place = 0;
  while (place < widths.length && known[place] === widths[place])
    place += 1;
  return place === widths.length;
}
// What a process keeps of a module's probes, for all of the module's
// evaluations: Vitest evaluates one again for every test file, and so does an
// import with a new query. In the process its points and its decisions have
// numbers of their own, from `point` and `decision` on: a log names them so.
function moduleOf(definition) {
  const { key, points, decisionWidths: widths } = definition;
  const known = builtinMapGet.call(state.modules, key);
  if (known !== void 0 && sameWidths(known.widths, widths))
    return known;
  const decisionFirsts = firstPlaces(widths.length, definition.decisionAliases);
  // A narrow decision's vectors have an epoch each, from its start on, and
  // one with an earlier one's id has that one's. A wide decision's are kept by
  // what they are (state.vectors).
  const vectorStarts = new Int32Array(widths.length);
  let vectors = 0;
  for (let place = 0; place < widths.length; place += 1) {
    const first = firstPlace(decisionFirsts, place);
    if (widths[place] > NARROW_DECISION) {
      vectorStarts[place] = -1;
    } else if (first !== place && widths[first] === widths[place]) {
      vectorStarts[place] = vectorStarts[first];
    } else {
      vectorStarts[place] = vectors;
      vectors += vectorOffsets[widths[place]];
    }
  }
  const hitEpochs = new Uint32Array(points);
  const vectorEpochs = new Uint32Array(vectors);
  const clock = state.probeV2Clock;
  const module = {
    key,
    points,
    widths,
    point: state.nextPoint,
    decision: state.nextDecision,
    row: [key, state.nextPoint, points, state.nextDecision, widths.length],
    // The last log that lists it (record).
    log: 0,
    pointFirsts: firstPlaces(points, definition.pointAliases),
    decisionFirsts,
    // A selection's outcomes -- short falsy, short truthy, right falsy, right
    // truthy -- are four consecutive points per site from the first index.
    selection: definition.selectionPoints ? definition.selectionPoints[0] : 0,
    selections: definition.selectionPoints ? 4 * definition.selectionPoints[1] : 0,
    // The epoch each place was last hit in, and each point by its first place.
    hitEpochs,
    pointEpochs: new Uint32Array(points),
    vectorStarts,
    vectorEpochs,
    // The names of its points and decisions, where a page or a wide decision
    // asks for one.
    pointSlots: [],
    decisionNames: [],
    wideVectors: [],
    // What a probe calls: this module's hit, by place alone. Outside a loop
    // the probe is the call alone and this makes its check, so it stays small
    // enough for V8 to inline where the code is hot. The epoch is NaN wherever
    // the clock is not fast, which no recorded epoch equals.
    hit(index) {
      if (hitEpochs[index] !== clock.e)
        recordHitApart(module, index);
    },
    // What a decision's outcome calls: this module's end, by decision alone,
    // with its vector and the outcome, which a false one leaves out
    // (`end(3, 1)`, `end(3, 2, 1)`). Nothing is evaluated in a decision used as
    // a value in a tree whose evaluation never reached it: every evaluation
    // evaluates its first condition.
    end(decision, encoded, outcome) {
      const start = vectorStarts[decision];
      if (encoded !== 0 && !(start >= 0 && vectorEpochs[start + encoded * 2 + (outcome ? 1 : 0)] === clock.e))
        recordVectorApart(module, decision, encoded, outcome);
    }
  };
  state.nextPoint += points;
  state.nextDecision += widths.length;
  builtinMapSet.call(state.modules, key, module);
  return module;
}
function modulePointSlot(module, index) {
  return module.pointSlots[index] || (module.pointSlots[index] = pointSlot(state, `~p${module.key}.${firstPlace(module.pointFirsts, index)}`));
}
function moduleDecisionName(module, decision) {
  return module.decisionNames[decision] || (module.decisionNames[decision] = `~d${module.key}.${firstPlace(module.decisionFirsts, decision)}`);
}
// What is kept of a wide decision's vectors, by their numbers, which say the
// same of the first conditions of any width: another version of the file can
// have more of them in that place.
function moduleVectors(module, decision) {
  return module.wideVectors[decision] || (module.wideVectors[decision] = mapIn(state.vectors, `${moduleDecisionName(module, decision)}\0${module.widths[decision]}`));
}
function registerProbeV2(definition) {
  var _a8, _b;
  const module = moduleOf(definition);
  // One for each evaluation, with what its code reads.
  const file = {
    module,
    clock: state.probeV2Clock,
    hitEpochs: module.hitEpochs,
    hit: module.hit,
    end: module.end,
    pendingDefaults: new Uint32Array(definition.defaultCount || 0),
    // For each tree of more than two leaves: what selectEndV2 and
    // selectNextV2 read.
    selectionTrees: definition.selectionTrees,
    none: optionalCallEmptySpread
  };
  // The module registering is loading until its top level ends: see trackV2.
  try {
    markModuleLoading(file);
  } catch {
  }
  file.loaded = () => {
    try {
      valueReadState().loading.delete(file);
    } catch {
    }
  };
  if (isBrowser) {
    state.probeV2Clock.fast = true;
    activateProbeV2Key(`browser\0${(_a8 = runtimeGlobal.__SUPERCOV_MCDC_TEST_ID__) != null ? _a8 : testId}\0${(_b = runtimeGlobal.__SUPERCOV_PHASE_ID__) != null ? _b : "unscoped"}`);
  } else {
    installProbeV2AsyncHook();
    // The hook sets the epoch when an async callback begins. Code that runs
    // before any did -- a script's own top level -- found it NaN, which no
    // epoch equals, so every probe there took the slow path every time: a
    // million-iteration loop ran 1,700 times slower than without Supercov.
    if (state.probeV2Clock.fast && Number.isNaN(state.probeV2Clock.e))
      activateProbeV2Context(runningContext());
  }
  return file;
}
// Every repeat of a probe in the same context ends at the first check, so it
// stays small enough for V8 to inline into the instrumented function; the
// rest runs once per context. minimatch's backtracking guard test needs a
// pathological match inside a second, and the full body in every call put it
// at ten times the uninstrumented time.
function coverageHitV2(file, index) {
  if (file.hitEpochs[index] !== file.clock.e)
    recordHit(file.module, index);
}
// The record a module's hit makes, called through a Proxy, which V8's
// optimizing compiler never inlines. Hot itself, the hit was compiled with the
// record inlined into it, and V8 then weighed inlining the hit at that
// compiled size (42 bytes of bytecode, 803 inlined): over its limit, so no
// hot caller inlined it. In Excalidraw's woff2 glue that left 600 million
// hits as calls, 2 s of one worker's time.
var recordHitApart = typeof Proxy === "function" ? new Proxy(recordHit, {}) : recordHit;
function recordHit(module, index) {
  const epoch = contextEpoch();
  const hitEpochs = module.hitEpochs;
  // Undefined where the module has no such place.
  if (hitEpochs[index] === epoch || hitEpochs[index] === void 0)
    return;
  hitEpochs[index] = epoch;
  const selection = index - module.selection;
  const selected = selection >= 0 && selection < module.selections;
  if (isBrowser) {
    const slot = modulePointSlot(module, index);
    recordPoint(slot, epoch);
    if (selected)
      recordLogicalOutcome(slot.id, selection & 3);
    return;
  }
  const first = firstPlace(module.pointFirsts, index);
  const point = module.point + first;
  if (module.pointEpochs[first] !== epoch) {
    module.pointEpochs[first] = epoch;
    record(epoch, module, 4 * point);
  }
  if (selected)
    record(epoch, module, 4 * (4 * point + (selection & 3)) + 1);
}
function decodeProbeV2Vector(conditionCount, encoded, outcome) {
  if (!Number.isSafeInteger(conditionCount) || conditionCount < 0 || conditionCount > 32 || !Number.isSafeInteger(encoded) || encoded < 0)
    return void 0;
  const values = [];
  let remaining = encoded;
  for (let index = 0; index < conditionCount; index += 1) {
    const digit = remaining % 3;
    values[index] = digit === 0 ? null : digit === 2;
    remaining = Math.floor(remaining / 3);
  }
  return remaining === 0 ? { values, outcome } : void 0;
}
function mcdcEndV2(file, decision, encoded, value) {
  file.end(decision, encoded, value);
  return value;
}
// Keep the recorder out of the hot probe's inlining budget, as for hits.
var recordVectorApart = typeof Proxy === "function" ? new Proxy(recordVector, {}) : recordVector;
function recordVector(module, decision, encoded, value) {
  const width = module.widths[decision];
  if (width === void 0 || !Number.isSafeInteger(encoded) || encoded < 0)
    return;
  const outcome = Boolean(value);
  const vector = encoded * 2 + (outcome ? 1 : 0);
  // A short decision has a bounded set of vectors: this one's epoch, and its
  // key under a leading 1 (vectorOffsets).
  const narrow = width <= NARROW_DECISION;
  if (narrow && vector >= vectorOffsets[width])
    return;
  const epoch = contextEpoch();
  let known;
  if (narrow) {
    const place = module.vectorStarts[decision] + vector;
    if (module.vectorEpochs[place] === epoch)
      return;
    module.vectorEpochs[place] = epoch;
  } else {
    known = describedProbe(moduleVectors(module, decision), vector);
    if (known.epoch === epoch)
      return;
    known.epoch = epoch;
  }
  if (isBrowser) {
    const observed = decodeProbeV2Vector(width, encoded, outcome);
    if (observed)
      recordDecision(moduleDecisionName(module, decision), observed);
  } else if (narrow) {
    record(epoch, module, 4 * (DECISION_KEYS * (module.decision + firstPlace(module.decisionFirsts, decision)) + vectorOffsets[width] + vector) + 2);
  } else {
    if (known.probe === void 0) {
      const observed = decodeProbeV2Vector(width, encoded, outcome);
      if (!observed)
        return;
      known.probe = { type: "decision", id: moduleDecisionName(module, decision), vector: observed };
    }
    record(epoch, void 0, 0, known);
  }
}
function applyInferredName(value, inferredName) {
  if (inferredName && typeof value === "function" && value.name === "") {
    Object.defineProperty(value, "name", {
      __proto__: null,
      value: inferredName,
      configurable: true
    });
  }
  return value;
}
var hostNamesParenthesizedAssignments = (() => {
  let candidate;
  candidate = function() {
  };
  return candidate.name === "candidate";
})();
function parenthesizedAssignmentValue(value, inferredName) {
  return hostNamesParenthesizedAssignments ? applyInferredName(value, inferredName) : value;
}
var selectionOutcomeKeys = ["SF", "ST", "RF", "RT"];
// A selection's outcome in a page, by the name of its point that was hit,
// whose branch the report reads from the point's id.
function recordLogicalOutcome(point, outcome) {
  const vectors = mapIn(state.logicals, point);
  const key = selectionOutcomeKeys[outcome];
  if (!builtinMapHas.call(vectors, key)) {
    builtinMapSet.call(vectors, key, { right: outcome >= 2, truthy: (outcome & 1) === 1 });
    workerEvidenceChanged();
  }
}
// A JSX expression container has nowhere to put a statement and cannot hold a
// bare comma operator, so a rendered expression carries its probe as a call
// that returns the value through. It records after the value evaluates: an
// expression that throws is reported unevaluated rather than covered.
// `a < b` (op 0), `a <= b` (1), `a > b` (2), `a >= b` (3). The operands were
// evaluated once, by the program, before this call; the relation is read
// from them only when both are primitives of one kind or both Dates, which
// no user code can observe, and the comparison itself runs once as written.
function compareRelation(left, right) {
  const lt = typeof left, rt = typeof right;
  if (lt === "number" && rt === "number" || lt === "string" && rt === "string" || lt === "bigint" && rt === "bigint") {
    if (left < right) return "lt";
    if (left > right) return "gt";
    return left === right ? "eq" : "unordered";
  }
  if (left instanceof Date && right instanceof Date) {
    const a = Date.prototype.getTime.call(left), b = Date.prototype.getTime.call(right);
    return a < b ? "lt" : a > b ? "gt" : a === b ? "eq" : "unordered";
  }
  if ((lt === "number" || lt === "bigint") && (rt === "number" || rt === "bigint")) {
    if (left < right) return "lt";
    if (left > right) return "gt";
    return left == right ? "eq" : "unordered";
  }
  return "other";
}
// Op 4: an equality the program evaluated as the argument; its value is
// recorded as "true" or "false" and handed back.
function compareV2(site, left, right, op) {
  const result = op === 4 ? left : op === 0 ? left < right : op === 1 ? left <= right : op === 2 ? left > right : left >= right;
  try {
    recordProbeOutcome(site, op === 4 ? result ? "true" : "false" : compareRelation(left, right));
  } catch {
  }
  return result;
}
// The mutants' probes (on unless SUPERCOV_MUTANTS=0). Each helper gets the
// values the program computed, does the program's own operation or
// call once, and records whether Stryker's replacement would have given a
// different value ("differs"), the same one ("same"), or cannot be told
// ("unknown"), under the site's id in the comparison records. Counterparts
// are computed only by built-ins on primitives (or on verified built-in
// arrays, strings, dates and Math), so no user code runs an extra time.
// Every repeat in the same context ends at the first check, as a hit's does:
// a snapshot keeps each outcome once per test, a process writing records
// once per context, and the report reads those as it reads a snapshot's.
function recordProbeOutcome(site, outcome) {
  if (isBrowser || state.snapshot !== void 0) {
    let outcomes = state.comparisons.get(site);
    if (outcomes === void 0) {
      outcomes = /* @__PURE__ */ new Set();
      state.comparisons.set(site, outcomes);
    }
    if (outcomes.has(outcome))
      return;
    outcomes.add(outcome);
    workerEvidenceChanged();
    return;
  }
  const known = describedProbe(mapIn(state.outcomes, site), outcome);
  if (known.epoch === state.probeV2Clock.e)
    return;
  const epoch = contextEpoch();
  if (known.epoch === epoch)
    return;
  known.epoch = epoch;
  if (known.probe === void 0)
    known.probe = { type: "comparison", id: site, outcome };
  record(epoch, void 0, 0, known);
}
function probePrimitive(value) {
  return value === null || typeof value !== "object" && typeof value !== "function" && typeof value !== "symbol";
}
// + - * / % << >> & | ; Stryker's replacement of each: - + / * * >> << | &
const probeArithmeticSwap = [1, 0, 3, 2, 2, 6, 5, 8, 7];
function probeArithmetic(left, right, op) {
  switch (op) {
    case 0: return left + right;
    case 1: return left - right;
    case 2: return left * right;
    case 3: return left / right;
    case 4: return left % right;
    case 5: return left << right;
    case 6: return left >> right;
    case 7: return left & right;
    default: return left | right;
  }
}
function probeCounterpart(result, left, right, op) {
  if (!probePrimitive(left) || !probePrimitive(right)) return "unknown";
  // `+` with a string operand gives a string, and `-` always a number (and
  // the reverse): they differ, whatever the operands. Working the other out
  // would also turn a string the program builds by `+` (which V8 keeps as a
  // rope) flat at every step: a path built a segment at a time copied every
  // prefix of itself, and dot-prop's test of 100,000 levels ran out of memory.
  if ((op === 0 || op === 1) && (typeof left === "string" || typeof right === "string")) return "differs";
  let other;
  try {
    other = probeArithmetic(left, right, probeArithmeticSwap[op]);
  } catch {
    return "differs";
  }
  return Object.is(result, other) ? "same" : "differs";
}
function arithV2(site, left, right, op) {
  const result = probeArithmetic(left, right, op);
  try {
    recordProbeOutcome(site, probeCounterpart(result, left, right, op));
  } catch {
  }
  return result;
}
// `x op= value`: `current` is x as the assignment read it, before `value`.
function assignV2(site, current, value, op) {
  try {
    let result;
    let outcome;
    try {
      result = probeArithmetic(current, value, op);
      outcome = probeCounterpart(result, current, value, op);
    } catch {
      outcome = "unknown";
    }
    recordProbeOutcome(site, outcome);
  } catch {
  }
  return value;
}
// A concise arrow's value: Stryker's mutant returns undefined.
function valueV2(site, value) {
  try {
    recordProbeOutcome(site, value === void 0 ? "undefined" : "defined");
  } catch {
  }
  return value;
}
// Module-level values (docs/design/strong-mutation.md, "Module-level
// values"). An object or array literal a module's top level makes, holding a
// module-level mutant, is read through a proxy: each read is a hit of a point
// of the literal -- one for any read, one for each key a mutant is under --
// credited as every hit is, to the test whose work read it. A read while a
// module loads is a hit of the literal's other points, its escapes: what that
// read took (a copy, a lookup table built from it) outlives the read, and the
// plan then takes every test that loaded the module, as without the proxies.
// The state is on the global object, so copies of this runtime in one realm
// agree on whether a module is loading.
const valueReadStateKey = Symbol.for("supercov.valueReads");
const capturedQueueMicrotask = typeof queueMicrotask === "function" ? queueMicrotask : void 0;
function valueReadState() {
  let reads = globalThis[valueReadStateKey];
  if (reads === void 0) {
    reads = { loading: /* @__PURE__ */ new Set(), resetQueued: false, targets: /* @__PURE__ */ new WeakMap(), cloneWrapped: false };
    try {
      Object.defineProperty(globalThis, valueReadStateKey, { __proto__: null, value: reads, configurable: true });
    } catch {
      return reads;
    }
  }
  return reads;
}
// A module is loading from its registration, the first thing its code does,
// to the end of its top level, where it calls its file's `loaded()`. One that
// throws there never gets to it: no module is loading once the code that
// loaded it gives up the thread, as module graphs evaluate synchronously, and
// the first microtask after runs once they are done. A module's top-level
// await gives it up too, and `resumeV2` marks it loading again where it
// resumes.
function markModuleLoading(file) {
  const reads = valueReadState();
  reads.loading.add(file);
  if (reads.resetQueued)
    return;
  reads.resetQueued = true;
  const reset = () => {
    reads.loading.clear();
    reads.resetQueued = false;
  };
  if (capturedQueueMicrotask !== void 0)
    capturedQueueMicrotask(reset);
  else
    Promise.resolve().then(reset);
}
function resumeV2(file, value) {
  try {
    markModuleLoading(file);
  } catch {
  }
  return value;
}
// `file`'s points from `base`: any read, any read while loading, then a read
// and a read while loading for each of `keys`.
function trackV2(file, base, keys, value) {
  if (value === null || typeof value !== "object" && typeof value !== "function")
    return value;
  let reads;
  try {
    reads = valueReadState();
    wrapStructuredClone(reads);
  } catch {
    return value;
  }
  const places = /* @__PURE__ */ new Map();
  for (let place = 0; place < keys.length; place += 1)
    places.set(keys[place], place);
  const note = (key) => {
    try {
      const place = typeof key === "string" ? places.get(key) : void 0;
      const loading = reads.loading.size > 0 ? 1 : 0;
      file.hit(base + loading);
      if (place !== void 0)
        file.hit(base + 2 + 2 * place + loading);
    } catch {
    }
  };
  const proxy = new Proxy(value, {
    __proto__: null,
    get(target, key, receiver) {
      note(key);
      return Reflect.get(target, key, receiver);
    },
    has(target, key) {
      note(key);
      return Reflect.has(target, key);
    },
    getOwnPropertyDescriptor(target, key) {
      note(key);
      return Reflect.getOwnPropertyDescriptor(target, key);
    },
    ownKeys(target) {
      note(void 0);
      return Reflect.ownKeys(target);
    },
    set(target, key, assigned, receiver) {
      note(key);
      return Reflect.set(target, key, assigned, receiver === proxy ? target : receiver);
    },
    defineProperty(target, key, descriptor) {
      note(key);
      return Reflect.defineProperty(target, key, descriptor);
    },
    deleteProperty(target, key) {
      note(key);
      return Reflect.deleteProperty(target, key);
    }
  });
  reads.targets.set(proxy, value);
  return proxy;
}
// structuredClone refuses a proxy. A value the program clones, which holds
// a tracked literal, is cloned as a copy read through it: every value the
// clone holds is read, as the clone reads it without the proxies.
function wrapStructuredClone(reads) {
  if (reads.cloneWrapped)
    return;
  reads.cloneWrapped = true;
  const native = globalThis.structuredClone;
  if (typeof native !== "function")
    return;
  const cloning = function structuredClone(value, options) {
    try {
      return arguments.length > 1 ? native(value, options) : native(value);
    } catch (error) {
      const copies = /* @__PURE__ */ new Map();
      let held = false;
      const copy = (inner) => {
        if (inner === null || typeof inner !== "object")
          return inner;
        if (copies.has(inner))
          return copies.get(inner);
        const tracked = reads.targets.has(inner);
        held || (held = tracked);
        if (!tracked && !Array.isArray(inner) && Object.getPrototypeOf(inner) !== Object.prototype && !(inner instanceof Map) && !(inner instanceof Set))
          return inner;
        if (inner instanceof Map) {
          const made2 = /* @__PURE__ */ new Map();
          copies.set(inner, made2);
          for (const [key, entry] of inner)
            made2.set(copy(key), copy(entry));
          return made2;
        }
        if (inner instanceof Set) {
          const made2 = /* @__PURE__ */ new Set();
          copies.set(inner, made2);
          for (const entry of inner)
            made2.add(copy(entry));
          return made2;
        }
        const made = Array.isArray(inner) ? new Array(inner.length) : {};
        copies.set(inner, made);
        for (const key of Object.keys(inner))
          made[key] = copy(inner[key]);
        return made;
      };
      const unwrapped = copy(value);
      if (!held)
        throw error;
      return arguments.length > 1 ? native(unwrapped, options) : native(unwrapped);
    }
  };
  try {
    Object.defineProperty(globalThis, "structuredClone", { __proto__: null, value: cloning, writable: true, configurable: true, enumerable: false });
  } catch {
  }
}
// Strong mutation (mutant schemata). A file instrumented in strong mode has
// every listed mutant behind a switch and reads one record from here when
// it loads, `strongSlot(file)`, with `file` its path from the project root
// as mutants.json keys it. Each switch reads the record's `a`, the index of
// the active mutant in the file's list (-1 for none), every time it is
// evaluated, and the active mutant's branch calls `h()`, which counts its
// evaluations and throws MutantTimeoutError past the limit, so a loop the
// mutant made endless ends where it runs. The state is kept on the global
// object, so copies of this runtime in one realm agree on it.
class MutantTimeoutError extends Error {
  constructor(file, index, hits) {
    super(`Supercov: mutant ${index} of ${file} was evaluated more than ${hits - 1} times`);
    this.name = "MutantTimeoutError";
    this.code = "SUPERCOV_MUTANT_TIMEOUT";
    this.file = file;
    this.index = index;
  }
}
const strongStateKey = Symbol.for("supercov.strongMutation");
// SUPERCOV_MUTANT_HIT_LIMIT: how often the active mutant may be evaluated in
// a process before its switch throws (docs/design/mutation-drivers.md).
function environmentHitLimit() {
  try {
    const given = typeof process !== "undefined" && process.env ? Number(process.env["SUPERCOV_MUTANT_HIT_LIMIT"]) : NaN;
    return Number.isSafeInteger(given) && given > 0 ? given : 1e6;
  } catch (e) {
    return 1e6;
  }
}
function strongState() {
  let strong = globalThis[strongStateKey];
  if (strong === void 0) {
    strong = { slots: /* @__PURE__ */ new Map(), file: void 0, index: -1, hits: 0, limit: environmentHitLimit() };
    Object.defineProperty(globalThis, strongStateKey, { value: strong, configurable: true });
  }
  return strong;
}
// `file#index`, or `-` for no mutant: what a strong pass's attempt names in
// its scope, and what SUPERCOV_ACTIVE_MUTANT names for a whole process.
const parsedMutants = /* @__PURE__ */ new Map();
function parseMutant(text) {
  if (typeof text !== "string")
    return void 0;
  let parsed = parsedMutants.get(text);
  if (parsed !== void 0)
    return parsed;
  if (text === "-") {
    parsed = { file: void 0, index: -1, key: text };
  } else {
    const at = text.lastIndexOf("#");
    const index = Number(text.slice(at + 1));
    if (at <= 0 || !/^\d+$/.test(text.slice(at + 1)) || !Number.isSafeInteger(index))
      return void 0;
    parsed = { file: text.slice(0, at), index, key: text };
  }
  parsedMutants.set(text, parsed);
  return parsed;
}
// The mutant of the attempt whose request is being served: a strong pass of
// browser tests gives each attempt its own mutant in its scope, which comes
// with every request the attempt sends and stays with the request's work.
// `undefined` outside any such attempt's work: the process's own mutant
// applies there.
function requestMutant(strong) {
  for (const resolve of strong.resolvers) {
    const scope = resolve();
    if (scope !== void 0)
      return parseMutant(scope.mutant);
  }
  return void 0;
}
function slotIndex(file) {
  const strong = strongState();
  if (strong.perRequest) {
    const mutant = requestMutant(strong);
    if (mutant !== void 0)
      return mutant.file === file ? mutant.index : -1;
  }
  return strong.file === file ? strong.index : -1;
}
// Each switch reads the slot's `a`. Where requests carry their own mutants
// it is read from the request being served, so one server runs several
// attempts' mutants at once; everywhere else it is a plain value, as cheap
// as a switch can be.
function requestSlot(slot, file) {
  Object.defineProperty(slot, "a", {
    configurable: true,
    enumerable: true,
    get: () => slotIndex(file),
    set: () => {
    }
  });
  return slot;
}
function enablePerRequestMutants() {
  if (isBrowser)
    return;
  const strong = strongState();
  if (strong.resolvers === void 0)
    strong.resolvers = /* @__PURE__ */ new Set();
  strong.resolvers.add(requestScopeOfThisRuntime);
  if (strong.perRequest)
    return;
  strong.perRequest = true;
  strong.requestHits = /* @__PURE__ */ new Map();
  for (const [file, slot] of strong.slots)
    requestSlot(slot, file);
}
function requestScopeOfThisRuntime() {
  const scope = currentRequestContext().scope;
  return scope !== void 0 && scope.mutant !== void 0 ? scope : void 0;
}
// A mutant evaluated past the limit: a loop it made endless. The process
// says so where the strong pass reads it (SUPERCOV_STRONG_RESULTS beside),
// since the error may never reach a test.
function noteMutantTimeout(file, index, attemptId) {
  const strong = strongState();
  try {
    if (typeof strong.onTimeout === "function") {
      strong.onTimeout(file, index, attemptId);
      return;
    }
    if (isBrowser || typeof process === "undefined")
      return;
    const results = process.env["SUPERCOV_STRONG_RESULTS"];
    const fs = results ? getFs() : void 0;
    if (!fs)
      return;
    fs.appendFileSync(`${results}.timeouts.jsonl`, JSON.stringify({
      mutant: `${file}#${index}`,
      attemptId: attemptId != null ? attemptId : null,
      pass: process.env["SUPERCOV_STRONG_RESTART"] || "main"
    }) + "\n");
  } catch (e) {
  }
}
function strongHit() {
  const strong = strongState();
  if (strong.perRequest) {
    let attemptId;
    for (const resolve of strong.resolvers) {
      const scope = resolve();
      if (scope !== void 0) {
        attemptId = scope.attemptId;
        break;
      }
    }
    const mutant = attemptId !== void 0 ? requestMutant(strong) : void 0;
    if (mutant !== void 0 && mutant.file !== void 0) {
      const key = `${attemptId}\0${mutant.key}`;
      const hits = (strong.requestHits.get(key) || 0) + 1;
      strong.requestHits.set(key, hits);
      if (hits === 1)
        noteRequestHit(mutant.key, attemptId);
      if (hits > strong.limit) {
        noteMutantTimeout(mutant.file, mutant.index, attemptId);
        throw new MutantTimeoutError(mutant.file, mutant.index, hits);
      }
      return;
    }
  }
  if (++strong.hits > strong.limit) {
    noteMutantTimeout(strong.file, strong.index);
    throw new MutantTimeoutError(strong.file, strong.index, strong.hits);
  }
  if (strong.hits === 1)
    noteEverywhereHit(strong);
}
// An attempt's own mutant ran here, in work one of its requests set off: the
// pass trusts a survivor of a shared server only where an attempt of it ran
// it (playwrightStrongReporter.mjs). A mutant its candidates reached when
// measured, which none of its attempts ran, ran where the request's switch
// never reached; it runs again alone, with the server started with it.
function noteRequestHit(mutant, attemptId) {
  try {
    if (isBrowser || typeof process === "undefined" || !process.env)
      return;
    const results = process.env["SUPERCOV_STRONG_RESULTS"];
    const fs = results ? getFs() : void 0;
    if (fs)
      fs.appendFileSync(`${results}.reached.jsonl`, JSON.stringify({ attemptId, mutant }) + "\n");
  } catch (e) {
  }
}
// A process started with a mutant switched on everywhere, in a round where
// each Playwright invocation runs one mutant of its own (its runner set
// SUPERCOV_ACTIVE_MUTANT for the processes it starts, the app's server among
// them): the mutant ran here, in a process that is neither the runner nor
// one of its workers. The round trusts a survivor only where its own server
// ran it.
function noteEverywhereHit(strong) {
  try {
    if (isBrowser || typeof process === "undefined" || !process.env)
      return;
    const env = process.env;
    const invocation = env["SUPERCOV_PLAYWRIGHT_INVOCATION"];
    const results = env["SUPERCOV_STRONG_RESULTS"];
    if (!invocation || !results || env["TEST_WORKER_INDEX"] !== void 0 || String(process.pid) === invocation)
      return;
    if (env["SUPERCOV_ACTIVE_MUTANT"] !== `${strong.file}#${strong.index}`)
      return;
    const fs = getFs();
    if (fs)
      fs.appendFileSync(`${results}.everywhere.jsonl`, JSON.stringify({ pid: process.pid, invocation, mutant: env["SUPERCOV_ACTIVE_MUTANT"] }) + "\n");
  } catch (e) {
  }
}
function strongSlot(file) {
  const strong = strongState();
  let slot = strong.slots.get(file);
  if (slot === void 0) {
    slot = { a: strong.file === file ? strong.index : -1, h: strongHit };
    if (strong.perRequest)
      requestSlot(slot, file);
    strong.slots.set(file, slot);
  }
  return slot;
}
function setActiveMutant(file, index) {
  const strong = strongState();
  const previous = strong.slots.get(strong.file);
  if (previous !== void 0)
    previous.a = -1;
  strong.file = file;
  strong.index = index;
  strong.hits = 0;
  const slot = strong.slots.get(file);
  if (slot !== void 0)
    slot.a = index;
  activateWasmInstances();
}
function clearActiveMutant() {
  setActiveMutant(void 0, -1);
}
function setMutantHitLimit(limit) {
  strongState().limit = limit;
}
function mutantHitCount() {
  return strongState().hits;
}
// A process a strong pass starts with a mutant switched on everywhere
// (SUPERCOV_ACTIVE_MUTANT=<file>#<index>: a server whose module-level code
// or background work the mutant changes), or a child started for one
// attempt's work, whose context names the attempt's mutant.
(function activateProcessMutant() {
  if (isBrowser || typeof process === "undefined" || !process.env)
    return;
  try {
    const named = parseMutant(process.env["SUPERCOV_ACTIVE_MUTANT"]);
    const carried = named === void 0 ? environmentRequestContext() : void 0;
    const mutant = named !== void 0 ? named : parseMutant(carried && carried.scope && carried.scope.mutant);
    if (mutant !== void 0 && mutant.file !== void 0 && strongState().file !== mutant.file)
      setActiveMutant(mutant.file, mutant.index);
  } catch (e) {
  }
})();
function isMutantTimeout(error) {
  return error instanceof MutantTimeoutError || error != null && error.code === "SUPERCOV_MUTANT_TIMEOUT";
}
const probeArray = Array.prototype, probeString = String.prototype, probeDate = Date.prototype;
const probeBuiltins = {
  array: new Map(["some", "every", "filter", "reverse", "slice", "sort", "find", "findIndex", "findLast", "findLastIndex"].filter((name) => typeof probeArray[name] === "function").map((name) => [name, probeArray[name]])),
  string: new Map(["charAt", "endsWith", "startsWith", "substr", "substring", "slice", "toLocaleLowerCase", "toLocaleUpperCase", "toLowerCase", "toUpperCase", "trim", "trimEnd", "trimStart"].filter((name) => typeof probeString[name] === "function").map((name) => [name, probeString[name]])),
  date: new Map(["setDate", "setTime", "setFullYear", "setMonth", "setHours", "setMinutes", "setSeconds", "setMilliseconds", "setUTCDate", "setUTCFullYear", "setUTCMonth", "setUTCHours", "setUTCMinutes", "setUTCSeconds", "setUTCMilliseconds"].map((name) => [name, probeDate[name]])),
  min: Math.min,
  max: Math.max,
  getTime: probeDate.getTime
};
// Stryker's swaps (StrykerJS 10.1.1); a name it removes has none.
const probeSwaps = {
  endsWith: "startsWith", startsWith: "endsWith", every: "some", some: "every",
  toLocaleLowerCase: "toLocaleUpperCase", toLocaleUpperCase: "toLocaleLowerCase",
  toLowerCase: "toUpperCase", toUpperCase: "toLowerCase", trimEnd: "trimStart", trimStart: "trimEnd",
  min: "max", max: "min", setDate: "setTime", setTime: "setDate", setFullYear: "setMonth", setMonth: "setFullYear",
  setHours: "setMinutes", setMinutes: "setHours", setSeconds: "setMilliseconds", setMilliseconds: "setSeconds",
  setUTCDate: "setTime", setUTCFullYear: "setUTCMonth", setUTCMonth: "setUTCFullYear",
  setUTCHours: "setUTCMinutes", setUTCMinutes: "setUTCHours", setUTCSeconds: "setUTCMilliseconds",
  setUTCMilliseconds: "setUTCSeconds"
};
const probeRemoved = /* @__PURE__ */ new Set(["charAt", "filter", "reverse", "slice", "sort", "substr", "substring", "trim"]);
function probeAllPrimitive(values) {
  for (const value of values) if (!probePrimitive(value)) return false;
  return true;
}
// The callback the program passed, called exactly as the built-in calls it;
// the wrapper only reads what it returned.
function probeObservedCallback(callback, arrow, observe) {
  return function(value, index) {
    const result = Reflect.apply(callback, this, arguments);
    try {
      observe(result, index);
      if (arrow !== void 0) recordProbeOutcome(arrow, result === void 0 ? "undefined" : "defined");
    } catch {
    }
    return result;
  };
}
// `pure` is a copy of a some/every callback the instrumenter found pure
// (pure_callback: no calls, no writes, only its parameters' properties), without
// the program's probes: where the call stopped at the first of several
// elements, the probe runs it through the other method to decide.
function probeArrayCall(site, receiver, name, arrow, args, pure) {
  const builtin = probeBuiltins.array.get(name);
  const length = receiver.length;
  if (name === "some" || name === "every" || name === "filter" || name.startsWith("find")) {
    if (typeof args[0] !== "function") return Reflect.apply(builtin, receiver, args);
    let calls = 0, lastIndex = -1;
    const observed = [probeObservedCallback(args[0], arrow, (_, index) => {
      calls++;
      lastIndex = index;
    })];
    for (let index = 1; index < args.length; index++) observed.push(args[index]);
    const result = Reflect.apply(builtin, receiver, observed);
    try {
      // Removing filter or slice gives back the receiver. A copy can be
      // changed independently even when every element was kept. A custom
      // species can return the receiver itself and have side effects.
      if (name === "filter") recordProbeOutcome(site, result !== receiver ? "differs" : "unknown");
      else if (name === "some" || name === "every") {
        // some stops at its first truthy outcome, every at its first falsy
        // one; the other method's value follows from the outcomes seen,
        // except when it stopped at the first element of several.
        const stoppedEarly = name === "some" ? result : !result;
        let outcome;
        if (calls === 0) outcome = "differs";
        else if (!stoppedEarly) outcome = "same";
        else if (calls > 1) outcome = "differs";
        else if (lastIndex === length - 1) outcome = "same";
        else if (typeof pure === "function") {
          // A throw from the copy (a property of null) is no answer.
          try {
            const other = Reflect.apply(probeBuiltins.array.get(name === "some" ? "every" : "some"), receiver, [pure]);
            outcome = other === result ? "same" : "differs";
          } catch {
            outcome = "unknown";
          }
        } else outcome = "unknown";
        recordProbeOutcome(site, outcome);
      }
    } catch {
    }
    return result;
  }
  if (name === "sort" || name === "reverse") {
    const before = probeBuiltins.array.get("slice").call(receiver);
    const result = Reflect.apply(builtin, receiver, args);
    try {
      let changed = before.length !== receiver.length;
      for (let index = 0; !changed && index < before.length; index++) changed = !Object.is(before[index], receiver[index]);
      recordProbeOutcome(site, changed ? "differs" : "same");
    } catch {
    }
    return result;
  }
  const result = Reflect.apply(builtin, receiver, args);
  try {
    recordProbeOutcome(site, result !== receiver ? "differs" : "unknown");
  } catch {
  }
  return result;
}
function probeStringCall(site, receiver, name, args) {
  const builtin = probeBuiltins.string.get(name);
  const result = Reflect.apply(builtin, receiver, args);
  try {
    if (probeRemoved.has(name)) recordProbeOutcome(site, Object.is(result, receiver) ? "same" : "differs");
    else if (probeSwaps[name] !== void 0) {
      if (!probeAllPrimitive(args)) recordProbeOutcome(site, "unknown");
      else {
        let other, threw = false;
        try {
          other = Reflect.apply(probeBuiltins.string.get(probeSwaps[name]), receiver, args);
        } catch {
          threw = true;
        }
        recordProbeOutcome(site, threw || !Object.is(result, other) ? "differs" : "same");
      }
    }
  } catch {
  }
  return result;
}
function probeDateCall(site, receiver, name, args) {
  const builtin = probeBuiltins.date.get(name);
  let copy;
  try {
    copy = probeAllPrimitive(args) ? new Date(probeBuiltins.getTime.call(receiver)) : void 0;
  } catch {
  }
  const result = Reflect.apply(builtin, receiver, args);
  try {
    if (copy === void 0) recordProbeOutcome(site, "unknown");
    else {
      let other, threw = false;
      try {
        other = Reflect.apply(probeBuiltins.date.get(probeSwaps[name]), copy, args);
      } catch {
        threw = true;
      }
      recordProbeOutcome(site, threw || !Object.is(result, other) ? "differs" : "same");
    }
  } catch {
  }
  return result;
}
function probeMathCall(site, name, args) {
  const result = Reflect.apply(probeBuiltins[name], Math, args);
  try {
    let numbers = true;
    for (const value of args) if (typeof value !== "number") numbers = false;
    if (!numbers) recordProbeOutcome(site, "unknown");
    else recordProbeOutcome(site, Object.is(result, Reflect.apply(probeBuiltins[probeSwaps[name]], Math, args)) ? "same" : "differs");
  } catch {
  }
  return result;
}
// `receiver.name(...)` as `methodV2(site, receiver, "name", arrow).name(...)`.
// For a built-in receiver whose method is the built-in, the stand-in makes
// the program's one call itself and compares Stryker's replacement; any
// other receiver comes back unchanged and the call is the program's own.
function methodV2(site, receiver, name, arrow, pure) {
  try {
    let call;
    if (Array.isArray(receiver)) {
      if (Object.getPrototypeOf(receiver) === probeArray && probeBuiltins.array.has(name) && receiver[name] === probeBuiltins.array.get(name))
        call = (args) => probeArrayCall(site, receiver, name, arrow, args, pure);
    } else if (typeof receiver === "string") {
      if (probeBuiltins.string.has(name) && probeString[name] === probeBuiltins.string.get(name))
        call = (args) => probeStringCall(site, receiver, name, args);
    } else if (receiver instanceof Date) {
      if (Object.getPrototypeOf(receiver) === probeDate && probeBuiltins.date.has(name) && receiver[name] === probeBuiltins.date.get(name))
        call = (args) => probeDateCall(site, receiver, name, args);
    } else if (receiver === Math) {
      if ((name === "min" || name === "max") && Math[name] === probeBuiltins[name])
        call = (args) => probeMathCall(site, name, args);
    }
    if (call !== void 0) return { [name]: (...args) => call(args) };
  } catch {
  }
  return receiver;
}
function renderedValueV2(file, index, value) {
  coverageHitV2(file, index);
  return value;
}
// `a || b` (kind 0), `a && b` (1), `a ?? b` (2), with the program's own
// operator between the two calls: the left operand records its short outcome
// when it decides the result -- truthy, falsy, present -- and the right one
// whether it came out truthy. The outcomes are the selection's four points.
function selectShortV2(file, first, value, kind) {
  if (kind === 0 ? value : kind === 1 ? !value : value !== null && value !== void 0)
    coverageHitV2(file, value ? first + 1 : first);
  return value;
}
function selectRightV2(file, first, value) {
  coverageHitV2(file, value ? first + 3 : first + 2);
  return value;
}
// A leaf of nested selections, `(a && b) || c`: the program's operators stay
// between the leaves, so a coverage tool the tests run flattens them into the
// one branch it reads without Supercov. Each step after the value names a
// selection above the leaf, nearest first, as `first * 4 + code`: code 3 when
// the leaf is on its right side, which records that side's outcome, and the
// operator's kind (0 `||`, 1 `&&`, 2 `??`) when on its left, which records the
// short outcome when the value decides it; otherwise the selection goes on to
// its right side, and the leaf decides nothing further up.
function selectPathV2(file, value) {
  for (let index = 2; index < arguments.length; index += 1) {
    const step = arguments[index];
    const code = step & 3;
    const first = (step - code) / 4;
    if (code === 3)
      coverageHitV2(file, value ? first + 3 : first + 2);
    else if (code === 0 ? value : code === 1 ? !value : value !== null && value !== void 0)
      coverageHitV2(file, value ? first + 1 : first);
    else
      break;
  }
  return value;
}
// A selection tree whose leaves stay the program's own expressions: each is
// the last operand of a comma that names it in the site's frame, so a type
// checker reading the instrumented copy narrows through `a && a.b` as it does
// in the source, and the tree's value is recorded here, once, for the leaf
// that produced it. What a leaf before the last decided on the way is known
// from where evaluation went next, and is recorded there as plain hits.
// Two leaves: the left one is last only when it decided the result.
function selectEnd2V2(file, first, value, right) {
  coverageHitV2(file, first + (right ? 2 : 0) + (value ? 1 : 0));
  return value;
}
// More: the leaf's steps, the ones selectPathV2 takes as arguments, come from
// the file's table, whose entry for a tree is `[steps of each leaf, for each
// leaf the points each leaf before it has decided by then]`.
function selectEndV2(file, tree, value, leaf) {
  const steps = file.selectionTrees[tree][0][leaf];
  for (let index = 0; index < steps.length; index += 1) {
    const step = steps[index];
    const code = step & 3;
    const first = (step - code) / 4;
    if (code === 3)
      coverageHitV2(file, value ? first + 3 : first + 2);
    else if (code === 0 ? value : code === 1 ? !value : value !== null && value !== void 0)
      coverageHitV2(file, value ? first + 1 : first);
    else
      break;
  }
  return value;
}
// Where one of several leaves can come before a leaf, the frame says which.
// Written out in the program as a choice, it would be a branch of the user's
// line to a coverage tool the tests run.
function selectNextV2(file, tree, from, to) {
  const points = file.selectionTrees[tree][1][to][from];
  if (points)
    for (let index = 0; index < points.length; index += 1)
      coverageHitV2(file, points[index]);
}
// `x ||= y`, `x &&= y`, `x ??= y` keep their operator and their single
// evaluation of the target: the right side goes through selectRightV2 (or the
// named form, for an anonymous function the assignment would have named), and
// a site temporary set to 1 after it tells the end whether the assignment was
// skipped, which is then the short outcome for the value the target kept.
function selectNamedRightV2(file, first, value, inferredName) {
  coverageHitV2(file, value ? first + 3 : first + 2);
  return applyInferredName(value, inferredName);
}
function selectAssignEndV2(file, first, value, right) {
  if (!right)
    coverageHitV2(file, value ? first + 1 : first);
  return value;
}
// `object?.member`: the short and continued outcomes are two V2 points.
// Whether the previous optional link of the chain being evaluated cut it
// short. In `a?.b?.c` the object of `?.c` is undefined when `a` is, though
// `?.c` never ran: `?.b` says so here and `?.c` records nothing. `links` has
// 1 when an earlier link of the chain runs first and 2 when a later one
// follows. Every link with a later one writes this and that later one reads
// and clears it, so code run in between -- a getter, a call -- that
// evaluates chains of its own leaves it as it found it. 4 means the earlier
// link is an optional call, whose frame `call` is 2 only if it went ahead.
var optionalChainCut = false;
function optionalSelectV2(file, first, value, links, call) {
  if (links & 1 && optionalChainCut || links & 4 && call !== 2) {
    optionalChainCut = (links & 2) !== 0;
    return value;
  }
  var nullish = value === null || value === void 0;
  coverageHitV2(file, nullish ? first : first + 1);
  optionalChainCut = nullish && (links & 2) !== 0;
  return value;
}
// Spread into an optional call's arguments to mark that the call went ahead:
// it yields nothing, and allocates nothing per call.
var optionalCallDone = { done: true, value: void 0 };
var optionalCallEmptyIterator = {
  next() {
    return optionalCallDone;
  }
};
var optionalCallEmptySpread = {
  [Symbol.iterator]() {
    return optionalCallEmptyIterator;
  }
};
// The site's state, read after the chain: 0 not reached, 1 reached and
// short-circuited, 2 called. Short and continued are two V2 points.
function optionalCallEndV2(file, first, value, state) {
  if (state)
    coverageHitV2(file, state === 2 ? first + 1 : first);
  return value;
}
// A default used is counted, in a slot of the file's typed array, until its
// function's body begins and records which of the two points it was. The
// slots were a Map keyed by the default's id: lru-cache's set and get
// destructure options with defaults, and the Map and the two calls behind
// each were a third of a hot loop.
function defaultSelectedV2(file, slot, value, inferredName) {
  file.pendingDefaults[slot] += 1;
  return inferredName ? applyInferredName(value, inferredName) : value;
}
function defaultEnteredV2(file, slot, defaultPoint, providedPoint) {
  const pending = file.pendingDefaults;
  if (pending[slot] > 0) {
    pending[slot] -= 1;
    coverageHitV2(file, defaultPoint);
  } else {
    coverageHitV2(file, providedPoint);
  }
}
function mcdcBegin(id, width) {
  return {
    id,
    values: Array.from({ length: width }, () => null)
  };
}
function mcdcCondition(frame, index, value) {
  frame.values[index] = Boolean(value);
  return value;
}
// A leading ternary 1 preserves unevaluated trailing conditions. The
// outcome is the low bit. Through width 30 the whole key is exact in a
// Number. Wider vectors and browser storage keep text keys.
var vectorOffsets = Array.from({ length: 31 }, (_, width) => 2 * 3 ** width);
function snapshotVectorKey(vector) {
  const values = vector.values;
  if (values.length > 30)
    return vectorKey(vector);
  let encoded = 1;
  for (let index = values.length - 1; index >= 0; index -= 1) {
    const value = values[index];
    encoded = encoded * 3 + (value === null ? 0 : value ? 2 : 1);
  }
  return encoded * 2 + (vector.outcome ? 1 : 0);
}
function mcdcEnd(frame, value) {
  const vector = { values: frame.values, outcome: Boolean(value) };
  if (isBrowser) {
    recordDecision(frame.id, vector);
    return value;
  }
  const known = describedProbe(mapIn(state.vectors, frame.id), snapshotVectorKey(vector));
  const epoch = contextEpoch();
  if (known.epoch !== epoch) {
    known.epoch = epoch;
    if (known.probe === void 0)
      known.probe = { type: "decision", id: frame.id, vector };
    record(epoch, void 0, 0, known);
  }
  return value;
}
// A decision's vector in a page.
function recordDecision(id, vector) {
  let decision = builtinMapGet.call(state.decisions, id);
  if (decision === void 0) {
    decision = { id, vectors: /* @__PURE__ */ new Map() };
    builtinMapSet.call(state.decisions, id, decision);
  }
  const key = vectorKey(vector);
  builtinMapSet.call(decision.vectors, key, vector);
  if (recordBrowserEvent("decision", id, vector, Date.now(), currentPhaseId(void 0), "browser", key))
    persistBrowser();
}
const directRuntimeApi = {
  activateCoverageScope,
  beginBufferedServerEvidence,
  bindCoverageContext,
  coverageCarrier,
  coverageContextEnvironment,
  coverageContextHeaders,
  cleanInstrumentationStack,
  withStackRoom,
  coverageHit,
  coverageHitV2,
  coverageSnapshot,
  coverageSnapshotColumns,
  decodeProbeV2Vector,
  defaultEnteredV2,
  defaultSelectedV2,
  enableRuntimeSnapshotEvidence,
  flushBufferedBackgroundEvidence,
  flushBufferedServerEvidence,
  mcdcBegin,
  mcdcCondition,
  mcdcEnd,
  mcdcEndV2,
  optionalCallEndV2,
  optionalSelectV2,
  renderedValueV2,
  parenthesizedAssignmentValue,
  phaseBelongsToAttempt,
  registerProbeV2,
  resetCoverage,
  runtimeSnapshot,
  selectShortV2,
  selectRightV2,
  compareV2,
  arithV2,
  assignV2,
  methodV2,
  valueV2,
  trackV2,
  resumeV2,
  strongSlot,
  setActiveMutant,
  clearActiveMutant,
  setMutantHitLimit,
  mutantHitCount,
  isMutantTimeout,
  MutantTimeoutError,
  selectNamedRightV2,
  selectAssignEndV2,
  selectPathV2,
  selectEnd2V2,
  selectEndV2,
  selectNextV2,
  takeNodeAssertionPhases,
  takeWasmRegions,
  appendWasmRecord,
  registerWasmRealm,
  withCoverageCarrier,
  withNodeAssertionPhase,
  bindNodeAssertionPhase,
  openNodeAssertionPhase,
  withRequestPhase,
  writeExclusiveBackgroundRecord
};
if (globalThis.__SUPERCOV_DIRECT_RUNTIME__ == null)
  globalThis.__SUPERCOV_DIRECT_RUNTIME__ = directRuntimeApi;
if (typeof process !== "undefined" && process.__SUPERCOV_DIRECT_RUNTIME__ == null)
  process.__SUPERCOV_DIRECT_RUNTIME__ = directRuntimeApi;
module.exports = {
  activateCoverageScope,
  beginBufferedServerEvidence,
  bindCoverageContext,
  coverageCarrier,
  coverageContextEnvironment,
  coverageContextHeaders,
  cleanInstrumentationStack,
  withStackRoom,
  coverageHit,
  coverageHitV2,
  coverageSnapshot,
  coverageSnapshotColumns,
  decodeProbeV2Vector,
  defaultEnteredV2,
  defaultSelectedV2,
  enableRuntimeSnapshotEvidence,
  flushBufferedBackgroundEvidence,
  flushBufferedServerEvidence,
  flushOnTermination,
  holdSignals,
  mcdcBegin,
  mcdcCondition,
  mcdcEnd,
  mcdcEndV2,
  optionalCallEndV2,
  optionalSelectV2,
  renderedValueV2,
  parenthesizedAssignmentValue,
  phaseBelongsToAttempt,
  registerProbeV2,
  resetCoverage,
  runtimeSnapshot,
  selectShortV2,
  selectRightV2,
  compareV2,
  arithV2,
  assignV2,
  methodV2,
  valueV2,
  trackV2,
  resumeV2,
  strongSlot,
  setActiveMutant,
  clearActiveMutant,
  setMutantHitLimit,
  mutantHitCount,
  isMutantTimeout,
  MutantTimeoutError,
  selectNamedRightV2,
  selectAssignEndV2,
  selectPathV2,
  selectEnd2V2,
  selectEndV2,
  selectNextV2,
  takeNodeAssertionPhases,
  takeWasmRegions,
  appendWasmRecord,
  registerWasmRealm,
  withCoverageCarrier,
  withNodeAssertionPhase,
  bindNodeAssertionPhase,
  openNodeAssertionPhase,
  withRequestPhase,
  writeExclusiveBackgroundRecord
};

},
"./sourceMaps.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// The copies' source maps, for a process that comes to need one: it prints a
// stack, asks Node for a map, or an assertion fails. Until then the module
// hooks hold them (moduleHooks.cjs says why).
const { Buffer } = require("node:buffer");
const Module = require("node:module");
const { isAbsolute, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { inspect } = require("node:util");
const vm = require("node:vm");
const { callSites, compile, files, heldFile, maps, part, pathOf } = require("./processStart.cjs");
const { LINKING } = require("./moduleHooks.cjs");

const [major, minor] = process.versions.node.split(".").map(Number);
// Supercov has Node map the project's files, not those of packages.
const SUPPORT = { nodeModules: false, generatedCode: true };
const setSupport = maps.setSourceMapsSupport ?? Module.setSourceMapsSupport;
/** Runs `work` with Node reading source maps. */
function withMaps(work) {
    const before = Module.getSourceMapsSupport();
    if (before.enabled)
        return work();
    const { holding } = maps;
    setSupport(true, SUPPORT);
    try {
        return work();
    }
    finally {
        // Unless what it ran has Node read them from here on.
        if (maps.holding === holding)
            setSupport(false, before);
    }
}
/** Gives Node a file's map. Node has it for as long as the module given back is there. */
function give(url, text) {
    const module = new Module(url);
    Reflect.apply(compile, module, [text, url, "commonjs"]);
    return module;
}
/** Gives Node the map of a file that is held, as if it had read it there. */
function giveFile(name, file) {
    // A map Node hands out says how long the file's lines are: the code is
    // there for that, blank, and nothing of it runs.
    file.given ||= give(name.startsWith("file:") ? name : pathToFileURL(name).href, file.code.replace(/[^\n\u2028\u2029]/g, " ") + file.map);
}
function giveNode(name) {
    const file = heldFile(name);
    if (file !== undefined)
        withMaps(() => giveFile(name, file));
}
function giveAll() {
    for (const [name, file] of maps.held)
        giveFile(name, file);
}
/** Node reads maps itself from here on. */
function release() {
    maps.holding = false;
    setSupport(true, SUPPORT);
    giveAll();
}
/** `util.getCallSites` for the function that calls this. */
function mappedCallSites(getCallSites, args) {
    if (maps.holding)
        withMaps(giveAll);
    // As many as were asked for, which is not one number where none is given,
    // and no frame of the two functions this adds.
    const { length } = getCallSites(...args);
    const options = typeof args[0] === "object" ? args[0] : args[1];
    return getCallSites(Math.min(length + 2, 200), ...(options?.sourceMap === undefined ? [] : [{ sourceMap: options.sourceMap }])).slice(2);
}

// ---- What the author wrote ------------------------------------------------

/** The map of a held file: Node's, if it was given that, or one for Supercov alone. */
function ownMap(name, file) {
    if (file.sourceMap === undefined && file.given)
        file.sourceMap = Module.findSourceMap(name);
    if (file.sourceMap === undefined) {
        const text = String(file.map);
        file.sourceMap = new Module.SourceMap(JSON.parse(Buffer.from(text.slice(text.indexOf(",") + 1), "base64").toString("utf8")));
    }
    return file.sourceMap;
}
/**
 * The author's place of what a file has at `line` and `column`: the file its
 * map names there, that file's text if the map has it, and the line and the
 * column. All count from one, as in a stack. Undefined where no map says.
 *
 * With `callsOwn`, a function of Supercov's is called there. Of an assertion
 * with an `await` in it that is one another returned, which V8 has at the
 * parenthesis: the author's own call is at the name.
 */
function authoredPlace(name, line, column, callsOwn = false) {
    const held = heldFile(name);
    const map = held === undefined ? Module.findSourceMap(name) : ownMap(name, held);
    const entry = map?.findEntry(line - 1, column - 1);
    if (entry?.originalSource === undefined || entry.originalLine === undefined)
        return undefined;
    const { sources, sourcesContent } = map.payload;
    const { originalSource } = entry;
    const file = sourcePath(originalSource, name);
    const text = sourcesContent?.[sources.indexOf(originalSource)];
    let at = entry.originalColumn;
    if (callsOwn) {
        const written = lineOf(text, entry.originalLine + 1);
        if (written?.[at] === "(")
            at = /[\w$\u0080-\uffff]+\s*$/.exec(written.slice(0, at))?.index ?? at;
    }
    return { file, text, line: entry.originalLine + 1, column: at + 1 };
}
/** The path of a map's `source`, which can be named from the file that has the map. */
function sourcePath(source, name) {
    if (isAbsolute(source))
        return source;
    const { href } = new URL(source, name.startsWith("file:") ? name : pathToFileURL(name).href);
    return href.startsWith("file:") ? fileURLToPath(href) : href;
}
const lineOf = (text, line) => text?.split(/\r?\n/, line)[line - 1];
/** Whether a stack's name for a file is that of one of Supercov's. */
const isOwn = (name) => typeof name === "string" && pathOf(name)?.startsWith(__dirname + sep) === true;

/** A stack as Node writes it, with each frame of a held file where the author has it. */
function stackOf(error, trace) {
    // Node's own formatter makes each frame a string, as these are.
    const stack = maps.nodeStack(error, trace.map(authoredFrame));
    if (trace[0]?.getFileName?.() === LINKING)
        correctImport(error, stack);
    return stack;
}
function authoredFrame(site, index, trace) {
    const name = site?.getFileName?.();
    const origin = typeof name === "string" ? undefined : site?.getEvalOrigin?.();
    if (origin !== undefined)
        return authoredOrigin(String(site));
    const [line, column] = heldFile(name) === undefined ? [] : [site.getLineNumber(), site.getColumnNumber()];
    const place = line && column && authoredName(name, line, column, index > 0 && isOwn(trace[index - 1]?.getFileName?.()));
    if (!place)
        return site;
    const text = String(site);
    const written = `${name}:${line}:${column}`;
    const at = text.lastIndexOf(written);
    return at < 0 ? text : text.slice(0, at) + place + text.slice(at + written.length);
}
/** A frame of code that was evaluated: `eval (eval at run (/app/a.js:3:5), <anonymous>:1:7)`. */
function authoredOrigin(text) {
    for (let at = text.indexOf(" ("); at >= 0; at = text.indexOf(" (", at + 2)) {
        const [written, file, line, column] = /^(.+?):(\d+):(\d+)\)/.exec(text.slice(at + 2)) ?? [];
        const place = written && authoredName(file, Number(line), Number(column));
        if (place)
            text = `${text.slice(0, at + 2)}${place})${text.slice(at + 2 + written.length)}`;
    }
    return text;
}
/** A place in a held file as a stack of the author's own run has it: an ES module by its URL. */
function authoredName(name, line, column, callsOwn) {
    const place = heldFile(name) && authoredPlace(name, line, column, callsOwn);
    return place ? `${fileAs(name, place.file)}:${place.line}:${place.column}` : undefined;
}
/** The author's file as a stack that has the copy's by `name` would have it. */
const fileAs = (name, file) => name.startsWith("file:") && isAbsolute(file) ? pathToFileURL(file).href + (/[?#].*$/.exec(name)?.[0] ?? "") : file;

// ---- The line above a stack -----------------------------------------------

/**
 * What Node notes of where an error is, to print above its stack: the file
 * and the line, the line's text, and marks below the place. It marks nothing
 * past a line's thousandth column or so.
 */
const NOTED = /^(.+):(\d+)\n(.*)\n([ \t]*)(\^*)\n/;
/** The same as the author's file has it, if Node noted a line of the copy. */
function authoredNote(noted, error, stack) {
    const [written, name, number, text, indent, marks] = NOTED.exec(noted) ?? [];
    const file = heldFile(name);
    const line = Number(number);
    if (file === undefined || lineOf(file.code, line) !== text)
        return undefined;
    const [at, length] = marks ? [indent.length, marks.length] : importIn(text, error.message) ?? [undefined, 1];
    // An error that is thrown is from the first frame of its stack.
    const place = at === undefined ? frameIn(stack, name) : authoredPlace(name, line, at + 1);
    const own = lineOf(place?.text, place?.line);
    if (!own)
        return undefined;
    const below = own.slice(0, place.column - 1).replace(/[^\t]/g, " ") + "^".repeat(length);
    return { name, written, file: fileAs(name, place.file), inFile: (file) => `${file}:${place.line}\n${own}\n${below}\n` };
}
/** Where a line names what its import did not find, and for how long. */
function importIn(line, message) {
    const [, from, missing] = /^The requested module '(.*?)' (?:does not provide an export named|contains conflicting star exports for name) '(.*?)'(?: with |$)/.exec(message) ?? [];
    if (missing === undefined)
        return undefined;
    // In what comes before the name of the module.
    const module = [...line.matchAll(/(['"])(.*?)\1/g)].find(([, , text]) => text === from);
    const before = line.slice(0, module?.index);
    const words = [...before.matchAll(/(['"]).*?\1|[\p{ID_Continue}$]+/gu)];
    const word = words.findLast(([text]) => text === missing || text.slice(1, -1) === missing) ??
        // A default import has a name of its own.
        words[words.findLastIndex(([text]) => text === "import") + 1];
    if (word === undefined)
        return undefined;
    // An export is marked with the name it is given.
    const end = word.index + word[0].length;
    const renamed = /\bexport\s*\{[^}]*$/.test(before.slice(0, word.index)) && /^\s+as\s+(?:(['"]).*?\1|[\p{ID_Continue}$]+)/u.exec(before.slice(end));
    return [word.index, word[0].length + (renamed ? renamed[0].length : 0)];
}
/** The place of the first frame of `stack` in the author's file whose copy is `name`. */
function frameIn(stack, name) {
    const { sources: [source], sourcesContent } = ownMap(name, heldFile(name)).payload;
    const file = sourcePath(source, name);
    for (const [, frame, line, column] of stack.matchAll(/^ +at (?:.*\(|async )?(.+):(\d+):(\d+)\)?$/gm))
        if (pathOf(frame) === file)
            return { file, text: sourcesContent?.[0], line: Number(line), column: Number(column) };
    return undefined;
}

/**
 * Of an error that says what an import did not find, Node puts the line of
 * the import before the stack. It is the copy's line, with what Supercov
 * added there, and becomes the author's as Node puts it there.
 */
let nameAuthored;
function correctImport(error, stack) {
    const settle = (value) => Object.defineProperty(error, "stack", { configurable: true, enumerable: false, writable: true, value });
    let waiting = true;
    Object.defineProperty(error, "stack", {
        configurable: true,
        enumerable: false,
        get: () => stack,
        set(value) {
            waiting = false;
            settle(value);
            const note = authoredNote(value, error, stack);
            if (note === undefined)
                return;
            const under = (file) => note.inFile(file) + value.slice(note.written.length);
            if (major !== 22)
                return settle(under(note.file));
            // Node 22 reads the importing module's URL here at once, to look
            // for what that imports: the copy's.
            settle(under(note.name));
            nameAuthored = () => error.stack === under(note.name) && settle(under(note.file));
            queueMicrotask(nameAuthored);
        },
    });
    // Node does that at once, if it does.
    queueMicrotask(() => waiting && settle(stack));
}

/**
 * Before Node prints the error that ends the process. Of an ES module that
 * fails while the program waits for it (one that is required, and from Node
 * 26.14 on any), Node notes the line then, to print it now: the copy's, as no
 * map was read. A program can neither read nor change that note. Node puts it
 * before the stack of an error that leaves a script, though, and prints
 * nothing above such a stack.
 */
function correctFatal(error) {
    const { message, stack } = error;
    const frames = (text) => text.indexOf("\n    at", text.indexOf(message) + message.length);
    // Node puts brackets around one that has none.
    if (frames(stack) < 0)
        return;
    // It prints an error of a class by the name of the class, but only where
    // the stack begins with the error's name.
    const shown = inspect(error, { customInspect: false });
    try {
        // A script's line that says this is not noted itself.
        new vm.Script("throw error; // node-do-not-add-exception-line").runInNewContext({ error });
    }
    catch {
        nameAuthored?.();
        const { stack: noted } = error;
        if (noted === stack)
            return;
        const note = authoredNote(noted, error, stack);
        const above = note === undefined ? noted.slice(0, noted.length - stack.length) : `${note.inFile(note.file)}\n`;
        error.stack = above + shown.slice(0, frames(shown)) + stack.slice(frames(stack));
    }
}

// Since these versions Node has the line of a failed assertion from V8, and
// from the map of its file where it reads maps. Before, it opened the file the
// call is in, and read on from there.
const LINE_BY_MAP = major >= 25 || (major === 24 && minor >= 9) || (major === 22 && minor >= 21);
const FALSY = "The expression evaluated to a falsy value:";
const PLACE = "file:///supercov/assertion";
let placed;
/**
 * What Node says of a failed `assert(value)`: the call, as the file has it
 * that called `ok`. An adapter's caller has it called from a file of
 * Supercov's, so it is called here once more, from code that says it is
 * where the author's call is. Undefined where that is not known. `above` is
 * the adapter's function, which the author called.
 */
function assertionText(ok, value, above) {
    let callsOwn = false;
    for (const site of callSites(above, 30) ?? []) {
        const name = site.getFileName();
        if (isOwn(name))
            callsOwn = true;
        else if (typeof name !== "string" || !name.startsWith("node:"))
            return pathOf(name) && textAt(ok, value, name, site, callsOwn);
        else if (!callsOwn)
            return undefined;
    }
    return undefined;
}
function textAt(ok, value, name, site, callsOwn) {
    const path = pathOf(name);
    const place = authoredPlace(name, site.getLineNumber(), site.getColumnNumber(), callsOwn) ??
        { line: site.getLineNumber(), column: site.getColumnNumber() };
    const file = part("./sourceText.cjs").authoredFile(path);
    let line;
    try {
        line = lineOf(place.text ?? files.readFileSync(file, "utf8"), place.line);
    }
    catch {
        return undefined;
    }
    if (!line)
        return undefined;
    const column = place.column - 1;
    if (!LINE_BY_MAP)
        return messageOf(ok, value, { filename: name === path ? file : pathToFileURL(file).href, lineOffset: place.line - 1, columnOffset: column });
    const map = JSON.stringify({ version: 3, sources: ["assertion"], sourcesContent: [line], names: [], mappings: `AAA${encoded(column)}` });
    return withMaps(() => {
        placed = give(PLACE, `//# sourceMappingURL=data:application/json;base64,${Buffer.from(map).toString("base64")}`);
        return messageOf(ok, value, { filename: PLACE });
    });
}
function messageOf(ok, value, place) {
    try {
        vm.compileFunction("ok(value)", ["ok", "value"], place)(ok, value);
    }
    catch (error) {
        if (typeof error?.message === "string" && error.message.startsWith(FALSY))
            return error.message;
    }
    return undefined;
}
/** A column as a source map has it. */
function encoded(column) {
    let text = "";
    let rest = column * 2;
    do {
        const digit = rest % 32;
        rest = Math.floor(rest / 32);
        text += "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[rest > 0 ? digit + 32 : digit];
    } while (rest > 0);
    return text;
}

module.exports = { assertionText, authoredPlace, correctFatal, giveNode, mappedCallSites, release, stackOf };

},
"./sourceText.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// A test can read a measured file as text instead of importing it: to check
// what it says, or to run it in a `vm` sandbox of its own, as a browser
// script's test does without a browser. The instrumented copy then changed
// the test's result: a test that parsed the script's first line failed on
// the runtime loader there, and a script run in a fresh context failed on
// "Cannot read properties of undefined (reading 'mcdcBegin')". A test file
// (`*.test.*`, `*.spec.*`, or one under test/, tests/, __tests__/, spec/ or
// e2e/) reads a measured file as its author wrote it. Everything else reads
// the copy: a server of the project's own, a bundler, a helper, so a browser
// is served what Supercov measures. Supercov's own browser fixtures serve
// public/app.js from a server.mjs that reads it with fs. Code run in a `vm`
// context that is a measured file, as written or as the copy, runs as the
// copy with the process's runtime there, so a sandboxed script is measured.
const { isAbsolute, resolve, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { callSites, files, measuredFiles, part, relativePath } = require("./processStart.cjs");
const { existsSync, readFileSync, realpathSync, statSync } = files;

const workspace = resolve(__dirname, "../..") + sep;
const authored = measuredFiles();
const authoredRoot = resolve(__dirname, ".authored");
const changedRoot = resolve(__dirname, ".changed");
const roots = [...new Set([workspace, (() => {
            try {
                return realpathSync(workspace);
            }
            catch {
                return workspace;
            }
        })()])];
const prefixes = sep === "/" ? roots.map((root) => root.endsWith("/") ? root : `${root}/`) : undefined;
const local = (file) => {
    // Absolute and with nothing to resolve: inside a root it starts with it.
    if (prefixes && typeof file === "string" && file[0] === "/" && !/\/\.{0,2}(?:\/|$)/.test(file)) {
        for (const prefix of prefixes)
            if (file.startsWith(prefix))
                return file.slice(prefix.length);
    }
    let absolute;
    try {
        absolute = resolve(file instanceof URL ? fileURLToPath(file) : file);
    }
    catch {
        return undefined;
    }
    for (const root of roots) {
        const inside = relativePath(root, absolute);
        if (inside !== ".." && !inside.startsWith(`..${sep}`) && !isAbsolute(inside))
            return inside.split(sep).join("/");
    }
    return undefined;
};
// The text a tool of the command wrote to the file, or what its author wrote.
const authoredText = (file) => {
    const changed = resolve(changedRoot, file);
    return existsSync(changed) ? changed : resolve(authoredRoot, file);
};
const testFile = (file) => /(?:^|\/)(?:tests?|__tests__|specs?|e2e)\//.test(file) ||
    /[._-](?:test|spec)\.[cm]?[jt]sx?$/.test(file);
// Whether the first frame above `above` that is not Supercov's is Node's
// module loader's, or the first of anyone's code an installed package's, by
// the frames as they ran. The loader reads what a `require` names, to run it:
// the copy, a few frames below the test that requires it. A process with
// source-map-support maps each frame of a stack it formats, which was
// most of what reading a file cost under Jest. A package's own code is no
// test, wherever a map says it was written. A directory a tool keeps in
// node_modules (`.cache`, `.vite-temp`) can hold a compiled test, and is
// left to the mapped frames.
const readByLoaderOrPackage = (above) => {
    const sites = callSites(above, 8);
    if (sites === undefined)
        return false;
    for (const site of sites) {
        if (site.isEval())
            return false;
        const file = site.getFileName();
        if (typeof file !== "string")
            continue;
        if (file.startsWith("node:internal/modules/"))
            return true;
        if (file.startsWith("node:"))
            continue;
        const segments = file.split(/[\\/]/);
        const packages = segments.lastIndexOf("node_modules");
        const own = segments.lastIndexOf(".supercov");
        // Supercov's runtime is a package of the copy's `.supercov`.
        if (own >= 0 && packages === own + 1)
            continue;
        return packages > own && !(segments[packages + 1] ?? ".").startsWith(".");
    }
    return false;
};
// Whether the first project frame above `above` is a test file's.
const readByTest = (above) => {
    if (readByLoaderOrPackage(above))
        return false;
    const holder = {};
    const limit = Error.stackTraceLimit;
    try {
        Error.stackTraceLimit = 8;
        Error.captureStackTrace(holder, above);
    }
    finally {
        Error.stackTraceLimit = limit;
    }
    for (const line of String(holder.stack).split("\n").slice(1)) {
        const frame = /\(?((?:file:\/\/)?[^\s()]+?):\d+:\d+\)?$/.exec(line.trim())?.[1];
        if (frame === undefined || frame.startsWith("node:"))
            continue;
        const caller = frame.startsWith("file:") ? fileURLToPath(frame) : frame;
        const inside = local(caller);
        // Supercov's own wrappers of the same read sit in between.
        if (inside?.split("/").includes(".supercov"))
            continue;
        if (inside === undefined || inside.split("/").includes("node_modules"))
            return false;
        return testFile(inside);
    }
    return false;
};
/** Where the author's text of a file is: the copy's own if it is as written. */
function authoredFile(file) {
    const inside = local(file);
    return inside !== undefined && authored.has(inside) ? authoredText(inside) : file;
}
/** The file to read for `target`, which `above` was called with. */
function asAuthored(target, above) {
    const inside = local(target);
    return inside !== undefined && authored.has(inside) && readByTest(above)
        ? authoredText(inside)
        : target;
}

// Measured files by their authored text, read the first time a `vm` call
// is given text as long as one of them.
let byText;
// How long each measured file's text is. Every process of a run looked
// at each file to know: a stat and two paths per file, about a third of
// a second of CPU per process of a Vitest suite of 900 measured files.
// What the author wrote stays as it is for the run, so its lengths are
// worked out once, by the first process, and kept beside the run's
// compiled code for the rest, which read that one file. A file a tool of
// the command wrote to is read as it is now, so where there is one, each
// file is looked at as before.
let known;
const lengths = () => known ??= measuredLengths();
function measuredLengths() {
    const directory = process.env.SUPERCOV_COMPILE_CACHE;
    const kept = directory
        ? resolve(directory, `authored-lengths-${listName(authored)}.json`)
        : undefined;
    const changed = existsSync(changedRoot);
    if (!changed && kept !== undefined) {
        try {
            return new Set(JSON.parse(readFileSync(kept, "utf8")));
        }
        catch { }
    }
    const found = new Set();
    for (const file of authored) {
        try {
            found.add(statSync(changed ? authoredText(file) : resolve(authoredRoot, file)).size);
        }
        catch { }
    }
    if (!changed && kept !== undefined) {
        try {
            part("./atomic.cjs").writeFileWhole(kept, JSON.stringify([...found]));
        }
        catch { }
    }
    return found;
}
/** The copy to run for `code`: itself when it is already instrumented. */
function copyOf(code) {
    if (typeof code !== "string")
        return undefined;
    if (code.includes("__SUPERCOV_DIRECT_RUNTIME__"))
        return code;
    if (!lengths().has(Buffer.byteLength(code)))
        return undefined;
    if (byText === undefined) {
        byText = new Map();
        for (const file of authored) {
            try {
                byText.set(readFileSync(authoredText(file), "utf8"), resolve(roots[0], file));
            }
            catch { }
        }
    }
    const copy = byText.get(code);
    if (copy === undefined)
        return undefined;
    try {
        const instrumented = readFileSync(copy, "utf8");
        return instrumented.includes("__SUPERCOV_DIRECT_RUNTIME__") ? instrumented : undefined;
    }
    catch {
        return undefined;
    }
}
// Tells the lists of measured files of one run apart, a workspace each: their
// length and FNV-1a. Not Node's hashes, which every process would load for it.
function listName(files) {
    const text = JSON.stringify([...files]);
    let hash = 0x811c9dc5;
    for (let at = 0; at < text.length; at++)
        hash = Math.imul(hash ^ text.charCodeAt(at), 0x01000193);
    return `${text.length}-${(hash >>> 0).toString(16)}`;
}

module.exports = { asAuthored, authoredFile, copyOf };

},
"./strongJob.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// One job of a strong pass run by the command itself (strongJobs.mjs): which
// test files and tests this process of the runner runs, and whether it stops
// at the first failure. The adapters ask it as a file loads and as each test
// is registered or starts; outside a strong pass there is no job and every
// test runs as written.
//
// SUPERCOV_STRONG_JOB names a JSON file:
//   { "files": { "<test file>": ["<test id>", ...] | null }, "known": [...],
//     "bail": true }
// A file in `files` runs its listed tests, or every test where the list is
// null. A file in `known` (every test file of the measured run) and not in
// `files` runs none. Any other file -- a helper the runner loads as a test
// file, a file the measured run did not have -- runs as written.
const { relative, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { readFileSync } = require("./processStart.cjs").files;

const jobKey = Symbol.for("supercov.strongJob");

function localFile(file) {
    if (!file)
        return undefined;
    const absolute = String(file).startsWith("file:") ? fileURLToPath(file) : String(file);
    return relative(process.cwd(), absolute).split(sep).join("/");
}

function read() {
    const path = typeof process !== "undefined" ? process.env?.SUPERCOV_STRONG_JOB : undefined;
    if (!path)
        return null;
    let spec;
    try {
        spec = JSON.parse(readFileSync(path, "utf8"));
    }
    catch {
        return null;
    }
    const files = new Map(Object.entries(spec.files ?? {}).map(([file, tests]) => [file, tests === null ? null : new Set(tests)]));
    const known = new Set(spec.known ?? []);
    let failed = false;
    return {
        bail: spec.bail === true,
        // Whether the runner should load this test file at all.
        runsFile(file) {
            const local = localFile(file);
            return local === undefined || files.has(local) || !known.has(local);
        },
        // Whether this test of this file runs.
        selects(file, testId) {
            const local = localFile(file);
            if (local === undefined)
                return true;
            if (!files.has(local))
                return !known.has(local);
            const tests = files.get(local);
            return tests === null || tests.has(testId);
        },
        // A test failed: with `bail`, every later test is skipped.
        fail() {
            failed = true;
        },
        get stopped() {
            return this.bail && failed;
        },
    };
}

/** The process's job, or null outside a strong pass's job. */
function strongJob() {
    // One job per process at a time, whichever copy of this module asks: a
    // resident runner (strongMochaHost.mjs) names the next job's file in
    // SUPERCOV_STRONG_JOB, and the job is read again.
    const path = typeof process !== "undefined" ? process.env?.SUPERCOV_STRONG_JOB : undefined;
    const cached = globalThis[jobKey];
    if (cached === undefined || cached.path !== path)
        Object.defineProperty(globalThis, jobKey, { value: { path, job: read() }, configurable: true, writable: true });
    return globalThis[jobKey].job;
}

module.exports = { strongJob };

},
"./supportNotes.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// The tests a process serves reach the project files it loaded and read: a
// mock server a suite starts, the app server. Where SUPERCOV_SUPPORT_DIR is
// set this process notes them in a file of its own, which the module hooks
// add its modules to and the runtime the tests the process served; a change to
// one of those files then affects those tests alone (`tests affected`,
// `merge`).
const Module = require("node:module");
const fs = require("node:fs");
const path = require("node:path");
const { fileURLToPath } = require("node:url");
const { resolve, sep } = path;
const { appendFileSync, mkdirSync } = require("./processStart.cjs").files;

/** Notes what this process reads from here on; the file it notes that in. */
function noteSupport(supportDirectory) {
    const supportFile = path.join(supportDirectory, `${process.pid}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}.jsonl`);
    // This process's own, not a parent's it inherited.
    process.env.__SUPERCOV_SUPPORT_FILE = supportFile;
    try {
        mkdirSync(supportDirectory, { recursive: true });
    }
    catch {
        // Then nothing is noted, and every test counts as before.
    }
    const projectRoot = process.env.SUPERCOV_PROJECT_ROOT;
    const INSTALLED = /[\\/]node_modules[\\/]/;
    const DOTTED = /(?:^|[\\/])\.{1,2}(?:[\\/]|$)/;
    const modulesOutside = Boolean(projectRoot) && !INSTALLED.test(`${projectRoot}${sep}`);
    const read = new Set();
    const noteRead = (target) => {
        try {
            // An installed package's file, told from the path as it is: an
            // absolute path through a `node_modules` directory, with no `.`
            // or `..` to resolve, under a project that is in none itself.
            if (modulesOutside && typeof target === "string" && target.startsWith(sep) && INSTALLED.test(target) && !DOTTED.test(target))
                return;
            const file = typeof target === "string"
                ? resolve(target)
                : target instanceof URL && target.protocol === "file:"
                    ? fileURLToPath(target)
                    : undefined;
            // The copy lives under `.supercov/`: what is the project's is
            // decided by the project root.
            const inside = file && projectRoot && file.startsWith(projectRoot + sep) ? file.slice(projectRoot.length + 1) : undefined;
            if (!inside || inside.startsWith(`.supercov${sep}`) || inside.split(sep).includes("node_modules") || read.has(file))
                return;
            read.add(file);
            appendFileSync(supportFile, `${JSON.stringify({ read: file })}\n`);
        }
        catch {
            // A read not noted counts for every test, as before.
        }
    };
    for (const name of ["readFileSync", "readFile"]) {
        const original = fs[name];
        fs[name] = function supercovNotedRead(target, ...rest) {
            noteRead(target);
            return original.call(this, target, ...rest);
        };
    }
    const readPromised = fs.promises.readFile;
    fs.promises.readFile = function supercovNotedRead(target, ...rest) {
        noteRead(target);
        return readPromised.call(this, target, ...rest);
    };
    Module.syncBuiltinESMExports();
    return supportFile;
}

module.exports = { noteSupport };

},
"./transport.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
const COVERAGE_SCOPE_HEADER = "x-supercov-scope";
const COVERAGE_PHASE_HEADER = "x-supercov-phase";
const COVERAGE_SCOPE_COOKIE = "__supercov_scope";
const COVERAGE_PHASE_COOKIE = "__supercov_phase";
// The same, for frames of the app on another of its hosts: a cookie that
// crosses sites must be Secure, and a Secure cookie is not sent over ws://,
// so the two cannot be one.
const COVERAGE_SCOPE_SITE_COOKIE = "__supercov_scope_site";
const COVERAGE_PHASE_SITE_COOKIE = "__supercov_phase_site";
// The phase a new document starts in: the last action's, since a document
// loads because of one (a navigation, a click that navigates). An assertion
// that starts while it loads does not change it.
const COVERAGE_DOCUMENT_PHASE_COOKIE = "__supercov_document_phase";
const COVERAGE_DOCUMENT_PHASE_SITE_COOKIE = "__supercov_document_phase_site";
/**
 * Runs at the start of every document of a context, as an init script, so it
 * reads nothing from this module. A document starts in the phase its cookie
 * names. Only this attempt's phase is taken: a copy of the script that a
 * context kept from an earlier test leaves a later test's phase alone.
 */
function startDocumentInPhase({ attemptId, phaseCookie, phaseSiteCookie }) {
    try {
        let phase;
        for (const part of document.cookie.split(";")) {
            const at = part.indexOf("=");
            const name = part.slice(0, at).trim();
            if (name !== phaseCookie && name !== phaseSiteCookie)
                continue;
            const value = decodeURIComponent(part.slice(at + 1));
            if (!value.startsWith(`${attemptId}:`))
                continue;
            phase = value;
            if (name === phaseCookie)
                break;
        }
        if (!phase)
            return;
        const coverageGlobal = globalThis;
        coverageGlobal.__SUPERCOV_PHASE_ID__ = phase;
        coverageGlobal.__SUPERCOV_ACTIVATE_PROBE_CONTEXT__?.(coverageGlobal.__SUPERCOV_MCDC_TEST_ID__ ?? "unscoped", phase);
    }
    catch {
        // A document that cannot read cookies keeps its stored phase.
    }
}
const COVERAGE_CARRIER_ENV = "SUPERCOV_CONTEXT";
const DEFAULT_SERVER_EVIDENCE_ROOT = "/tmp/supercov-server-evidence";
// Buffer as it was when Supercov loaded. Tests replace globals -- axios's set
// `globalThis.Buffer = undefined` to check it copes -- and the runtime runs
// inside those tests; it must not fail where the application does not.
var capturedBuffer = typeof Buffer === "undefined" ? void 0 : Buffer;

function configuredServerEvidenceRoot() {
    return typeof process !== "undefined" &&
        process.env?.["SUPERCOV_SERVER_EVIDENCE_ROOT"]
        ? process.env["SUPERCOV_SERVER_EVIDENCE_ROOT"]
        : DEFAULT_SERVER_EVIDENCE_ROOT;
}
function nonEmpty(value) {
    return typeof value === "string" && value.length > 0;
}
function safeKey(value) {
    return /^[a-zA-Z0-9_-]+$/.test(value);
}
function pathComponent(value) {
    const safe = value.replace(/[^a-zA-Z0-9_-]/g, "_");
    return safe || "unscoped";
}
function encodeCoverageScope(scope) {
    return new URLSearchParams({
        v: String(scope.version),
        r: scope.runId,
        w: scope.workerId,
        t: scope.testId,
        k: scope.testKey,
        a: String(scope.retry),
        i: scope.attemptId,
        // A strong pass's attempt names its mutant (`file#index`, `-` for none).
        ...(scope.mutant ? { m: scope.mutant } : {}),
    }).toString();
}
function decodeCoverageScope(encoded) {
    if (!encoded)
        return undefined;
    try {
        const values = new URLSearchParams(encoded);
        const runId = values.get("r");
        const workerId = values.get("w");
        const testId = values.get("t");
        const testKey = values.get("k");
        const attemptId = values.get("i");
        const retry = Number(values.get("a"));
        const mutant = values.get("m");
        if (values.get("v") !== "1" ||
            (mutant !== null && !/^(?:-|.+#\d+)$/.test(mutant)) ||
            !nonEmpty(runId) ||
            !nonEmpty(workerId) ||
            !nonEmpty(testId) ||
            !nonEmpty(testKey) ||
            !safeKey(testKey) ||
            !nonEmpty(attemptId) ||
            !safeKey(attemptId) ||
            !Number.isSafeInteger(retry) ||
            retry < 0)
            return undefined;
        return {
            version: 1,
            runId,
            workerId,
            testId,
            testKey,
            retry,
            attemptId,
            ...(mutant !== null ? { mutant } : {}),
        };
    }
    catch {
        return undefined;
    }
}
function encodeCoverageCarrier(carrier) {
    return capturedBuffer.from(JSON.stringify(carrier), "utf8").toString("base64url");
}
function decodeCoverageCarrier(encoded) {
    if (!encoded)
        return undefined;
    try {
        const value = JSON.parse(capturedBuffer.from(encoded, "base64url").toString("utf8"));
        if (value.version !== 1)
            return undefined;
        if (value.scope) {
            const roundTrip = decodeCoverageScope(encodeCoverageScope(value.scope));
            if (!roundTrip)
                return undefined;
        }
        if (value.phaseId !== undefined && value.phaseId.length === 0)
            return undefined;
        return value;
    }
    catch {
        return undefined;
    }
}
function serverRunEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
    return `${root.replace(/\/+$/, "")}/${pathComponent(runId)}`;
}
function serverEvidenceDirectory(scope, root = configuredServerEvidenceRoot()) {
    return `${serverRunEvidenceDirectory(scope.runId, root)}/attempts`;
}
function serverEvidencePath(scope, root = configuredServerEvidenceRoot()) {
    return `${serverEvidenceDirectory(scope, root)}/${pathComponent(scope.attemptId)}.jsonl`;
}
function backgroundEvidenceDirectory(runId, root = configuredServerEvidenceRoot()) {
    return `${serverRunEvidenceDirectory(runId, root)}/background`;
}
function backgroundEvidencePath(runId, processId = typeof process === "undefined" ? "unknown" : String(process.pid), root = configuredServerEvidenceRoot()) {
    return `${backgroundEvidenceDirectory(runId, root)}/${pathComponent(processId)}.jsonl`;
}

module.exports = {
    backgroundEvidenceDirectory,
    backgroundEvidencePath,
    COVERAGE_CARRIER_ENV,
    COVERAGE_DOCUMENT_PHASE_COOKIE,
    COVERAGE_DOCUMENT_PHASE_SITE_COOKIE,
    COVERAGE_PHASE_COOKIE,
    COVERAGE_PHASE_HEADER,
    COVERAGE_PHASE_SITE_COOKIE,
    COVERAGE_SCOPE_COOKIE,
    COVERAGE_SCOPE_HEADER,
    COVERAGE_SCOPE_SITE_COOKIE,
    decodeCoverageCarrier,
    decodeCoverageScope,
    DEFAULT_SERVER_EVIDENCE_ROOT,
    encodeCoverageCarrier,
    encodeCoverageScope,
    serverEvidenceDirectory,
    serverEvidencePath,
    serverRunEvidenceDirectory,
    startDocumentInPhase,
};

},
"./vitestCache.cjs": function (exports, require, module, __filename, __dirname) { "use strict";
// What a Vitest worker keeps from one test file to the next: the code V8
// compiled, and the files Vitest's server has already returned.
const Module = require("node:module");
const { resolve } = require("node:path");
const vm = require("node:vm");
const { fileMode, files, makeDirectory, own, ownCrypto, part } = require("./processStart.cjs");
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
        const key = createHash("sha256")
            .update(code, "utf16le")
            .update("\0")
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
    own?.keep();
    const state = vm.runInThisContext[STATE];
    if (!state || state.unsaved.length === 0)
        return;
    const scripts = state.unsaved.splice(0);
    try {
        makeDirectory(state.directory);
        for (const [file, script] of scripts) {
            const partial = `${file}.${process.pid}.${Math.random().toString(36).slice(2)}`;
            writeFileSync(partial, script.createCachedData(), { mode: fileMode() });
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

},
})
