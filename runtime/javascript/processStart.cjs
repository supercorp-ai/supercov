"use strict";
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
const { appendFileSync, chmodSync, closeSync, existsSync, fstatSync, fsyncSync, mkdirSync, openSync, readFileSync, readSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } = fs;
const files = { appendFileSync, chmodSync, closeSync, existsSync, fstatSync, fsyncSync, mkdirSync, openSync, readFileSync, readSync, realpathSync, renameSync, rmSync, statSync, writeFileSync };
const { random } = Math;
const { dlopen, hrtime, getBuiltinModule: nodeBuiltin, reallyExit } = process;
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

/** A list the engine left beside the runtime, empty where it left none. */
function listed(name) {
    try {
        return JSON.parse(readFileSync(`${__dirname}${sep}${name}`, "utf8"));
    }
    catch {
        return [];
    }
}
let rewritten;
let measured;
/** The files of the copy that Supercov rewrote, by path from its root. */
function measuredFiles() {
    rewritten ??= listed("authored-sources.json");
    return measured ??= new Set(rewritten);
}
let sizes;
/**
 * How many bytes of such a file are its code, which its map follows, and how
 * many it has with that. Undefined for another file.
 */
function sizesOf(file) {
    rewritten ??= listed("authored-sources.json");
    // Two for each file, in the order of the names, which are sorted.
    sizes ??= listed("authored-sizes.json");
    let low = 0;
    let high = rewritten.length;
    while (low < high) {
        const middle = (low + high) >> 1;
        if (rewritten[middle] < file)
            low = middle + 1;
        else
            high = middle;
    }
    return rewritten[low] === file && low * 2 < sizes.length ? { code: sizes[low * 2], whole: sizes[low * 2 + 1] } : undefined;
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
    // And for the end of the process.
    Object.defineProperty(process, Symbol.for("supercov.ending"), { value: { leaveAtOnce, noteListeners }, configurable: true });
    mayLeave();
}

// ---- How a process ends ---------------------------------------------------

// Before a process whose work is done ends, Node takes apart all it made for
// it: each handle, each module, the heap. That takes two or three milliseconds,
// and nothing outside the process shows it. `process.exit()` leaves it to the
// system, and so does a process here that ended well, once every listener for
// its "exit" has run. Not one that has more to do then, or may have:
// - promises that a listener of the program's made, which Node still runs;
// - what an addon does as Node takes it apart;
// - a database that Node closes, a server whose socket's file it removes, or
//   what else was open without keeping the process alive.
// Threads still at work are none of these: both ways stop them first. (An
// `import` of `node:util` loads `worker_threads`.)
const TAKEN_APART = /^NativeModule (?:cluster|ffi|https?|http2|inspector|quic|repl|sqlite|tls|trace_events|wasi)\b/;
const SHOWS_THE_END = /--(?:build[-_]snapshot|inspect|trace[-_]exit)/;
let nodeEnds = true;
function mayLeave() {
    const { chdir, execArgv, moduleLoadList, platform, versions } = process;
    // The `net` a process has for what it prints is there once it prints, and
    // one that is there by now is that of its channel to who started it. A
    // Node that tells of no `import` could not say when the program asks.
    if (typeof reallyExit !== "function" || typeof Module.registerHooks !== "function" ||
        versions.bun || versions.electron || platform === "win32" || chdir.disabled ||
        (moduleLoadList?.includes("NativeModule net") ?? true) ||
        SHOWS_THE_END.test(`${execArgv.join(" ")} ${process.env.NODE_OPTIONS}`))
        return;
    nodeEnds = false;
    onBuiltin("net", () => {
        nodeEnds = true;
    });
    process.dlopen = {
        dlopen(...args) {
            nodeEnds = true;
            return Reflect.apply(dlopen, this, args);
        },
    }.dlopen;
    for (const name of ["prependListener", "prependOnceListener"]) {
        const { [name]: prepend } = process;
        Object.defineProperty(process, name, {
            configurable: true,
            writable: true,
            value: {
                [name](...args) {
                    nodeEnds ||= args[0] === "exit";
                    return Reflect.apply(prepend, this, args);
                },
            }[name],
        });
    }
}
/**
 * Whether the program listens for the end of the process: Supercov's own
 * listeners have names that say whose they are. Asked before one of those is
 * put in, too: what is called before it can be gone when its turn comes.
 */
function noteListeners() {
    nodeEnds ||= process.listeners("exit").some(({ name }) => !String(name).startsWith("supercov"));
}
/** Ends the process, from a listener for its "exit", where nothing is left to do after those. */
async function leaveAtOnce(code) {
    try {
        noteListeners();
        if (nodeEnds || code !== 0 || process.reallyExit !== reallyExit || Object.hasOwn(process, "emit") ||
            process.moduleLoadList.some((name) => TAKEN_APART.test(name)))
            return;
        // Node still runs what waits for a promise after the last listener.
        await undefined;
        if (!process.exitCode)
            Reflect.apply(reallyExit, process, [code]);
    }
    catch {
        // Node ends it.
    }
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
    if (!configuredPath)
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
    leaveAtOnce,
    localFile,
    makeDirectory,
    maps,
    measuredFiles,
    modules,
    noteListeners,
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
    sizesOf,
    safeArgument,
    setRuntime,
    sharesFiles,
    start,
    writeNodeTestProcessTime,
    writePlaywrightCacheWhole,
};
