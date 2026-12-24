var __rewriteRelativeImportExtension = (this && this.__rewriteRelativeImportExtension) || function (path, preserveJsx) {
    if (typeof path === "string" && /^\.\.?\//.test(path)) {
        return path.replace(/\.(tsx)$|((?:\.d)?)((?:\.[^./]+?)?)\.([cm]?)ts$/i, function (m, tsx, d, ext, cm) {
            return tsx ? preserveJsx ? ".jsx" : ".js" : d && (!ext || !cm) ? m : (d + ext + "." + cm.toLowerCase() + "js");
        });
    }
    return path;
};
import Module, { register, syncBuiltinESMExports } from "node:module";
import fs, { closeSync, openSync, readFileSync, realpathSync, unlinkSync } from "node:fs";
import path, { basename, dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { installLaunchSupervisor, wrapImportedCapability } from "./launchSupervisor.mjs";
import { __supercovBindCapabilityWrapper } from "./capability.mjs";
import { adaptRunnerEntry, noteSkippedCoverageThresholds } from "./runnerEntry.mjs";
import { writeFileWhole, writePlaywrightCacheWhole } from "./atomic.mjs";
// Supercov runs Node with --enable-source-maps so a stack through an
// instrumented copy names the project's file. The flag also reads the maps
// every package ships, which a plain run never does: a third of the CPU a
// measured Vitest suite added. Where Node can, Supercov's flag maps the
// project's files alone, unless the command asked for maps itself: a second
// flag in NODE_OPTIONS, or one on its own command line.
if ((process.env.NODE_OPTIONS ?? "").split(/\s+/).filter((option) => option === "--enable-source-maps").length === 1 &&
    !process.execArgv.includes("--enable-source-maps") &&
    typeof Module.setSourceMapsSupport === "function")
    Module.setSourceMapsSupport(true, { nodeModules: false, generatedCode: true });
// `node --check` with source maps on fails on any file with an inline map
// ("TypeError: WeakRef: invalid target", Node 24), and every instrumented
// copy has one: a site's `node --check assets/scripts/landing.js` failed its
// test command. A syntax check runs nothing that a stack trace could name.
if (process.execArgv.includes("--check") || process.execArgv.includes("-c")) {
    if (typeof Module.setSourceMapsSupport === "function")
        Module.setSourceMapsSupport(false);
    else
        process.setSourceMapsEnabled?.(false);
}
installLaunchSupervisor();
// Playwright's compile cache, written whole (atomic.mjs says why).
writePlaywrightCacheWhole();
// Instrumented sources import the browser-safe capability seam; bind the
// real supervisor implementation before any user module evaluates.
__supercovBindCapabilityWrapper(wrapImportedCapability);
// Long-running commands are diagnosed without changing their runner's exit
// semantics. The first preloaded Node process atomically elects itself for the
// run and periodically reports public active-resource types. This deliberately
// uses no Unix signal: a launch tree may contain uninstrumented Node children,
// and signalling one would terminate a healthy command by default.
const verboseDiagnostics = [process.env.SUPERCOV_VERBOSE, process.env.SUPERCOV_DEBUG]
    .some(value => value === "1" || value === "true" || value === "yes");
if (verboseDiagnostics && !process.__SUPERCOV_DIAGNOSTIC_REPORTER__) {
    process.__SUPERCOV_DIAGNOSTIC_REPORTER__ = true;
    const ownerFile = process.env.SUPERCOV_DIAGNOSTIC_OWNER_FILE;
    let ownerDescriptor;
    try {
        if (ownerFile)
            ownerDescriptor = openSync(ownerFile, "wx");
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
                closeSync(ownerDescriptor);
            }
            catch { }
            try {
                unlinkSync(ownerFile);
            }
            catch { }
        });
    }
}
// Direct instrumentation must initialize the collector before script files
// with no import boundary evaluate. Other modes let the runner adapter or an
// instrumented module load it, except when durable remote evidence requires it.
if (process.env.SUPERCOV_DURABLE_EVIDENCE_EACH_TEST === "1" ||
    process.env.SUPERCOV_DIRECT_INSTRUMENTATION === "1") {
    // A translated remote/VM command can execute an ahead-of-run transformed
    // test through an opaque runner that bypasses the ordinary Playwright or
    // node:test import boundary. The remote-launch adapter marks that process;
    // initialize the runtime before its transformed module can evaluate.
    globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= await import("./runtime.mjs");
    process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
    // Generic builds can contain script files with no import/export syntax.
    // They cannot import the collector without changing their module semantics,
    // and may evaluate before any ESM instrumented file imports it.
    globalThis.__supercovRuntime ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
}
// Next.js runs a middleware and a route with `runtime = "edge"` in a VM
// context of its own, the Edge Runtime's, and that context's global is not
// this one. An instrumented file found no runtime there: every request to an
// application with a middleware.ts failed on "Cannot read properties of
// undefined (reading 'mcdcBegin')", and `next build` failed collecting page
// data for an edge route. Such a context reads this process's runtime, so
// what runs there is measured like the rest of the server.
const virtualMachine = Module._load("node:vm", undefined, false);
const createContext = virtualMachine.createContext;
virtualMachine.createContext = function createContextWithRuntime(...parameters) {
    const context = Reflect.apply(createContext, this, parameters);
    if (parameters[1]?.name === "Edge Runtime") {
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
    return context;
};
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
installProjectSourceText();
// Tells the lists of measured files of one run apart, a workspace each: their
// length and FNV-1a. Not Node's hashes, which every process would load for it.
function listName(files) {
    const text = JSON.stringify([...files]);
    let hash = 0x811c9dc5;
    for (let at = 0; at < text.length; at++)
        hash = Math.imul(hash ^ text.charCodeAt(at), 0x01000193);
    return `${text.length}-${(hash >>> 0).toString(16)}`;
}
function installProjectSourceText() {
    const workspace = fileURLToPath(new URL("../../", import.meta.url));
    let authored;
    try {
        authored = new Set(JSON.parse(readFileSync(new URL("./authored-sources.json", import.meta.url), "utf8")));
    }
    catch {
        return;
    }
    if (authored.size === 0)
        return;
    const authoredRoot = fileURLToPath(new URL("./.authored/", import.meta.url));
    const changedRoot = fileURLToPath(new URL("./.changed/", import.meta.url));
    const roots = [...new Set([workspace, (() => {
                try {
                    return realpathSync(workspace);
                }
                catch {
                    return workspace;
                }
            })()])];
    // Not through the module's own `relative`, which is patched below: every
    // read of a measured file, one per module of each test file under Jest,
    // looked the file up there as well.
    const relativePath = path.relative;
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
    const { readFileSync: readSync, readFile: readCallback, existsSync: exists } = fs;
    const { readFile: readPromise } = fs.promises;
    // The text a tool of the command wrote to the file, or what its author wrote.
    const authoredText = (file) => {
        const changed = resolve(changedRoot, file);
        return exists(changed) ? changed : resolve(authoredRoot, file);
    };
    const testFile = (file) => /(?:^|\/)(?:tests?|__tests__|specs?|e2e)\//.test(file) ||
        /[._-](?:test|spec)\.[cm]?[jt]sx?$/.test(file);
    // Whether the first frame above `above` that is not Supercov's or Node's
    // is an installed package's, by the frames as they ran. A process with
    // source-map-support maps each frame of a stack it formats, which was
    // most of what reading a file cost under Jest. A package's own code is no
    // test, wherever a map says it was written. A directory a tool keeps in
    // node_modules (`.cache`, `.vite-temp`) can hold a compiled test, and is
    // left to the mapped frames.
    const readByPackage = (above) => {
        const holder = {};
        const limit = Error.stackTraceLimit;
        const prepare = Object.getOwnPropertyDescriptor(Error, "prepareStackTrace");
        let sites;
        try {
            Error.stackTraceLimit = 8;
            Error.prepareStackTrace = (_error, frames) => frames;
            Error.captureStackTrace(holder, above);
            sites = holder.stack;
        }
        catch {
            return false;
        }
        finally {
            Error.stackTraceLimit = limit;
            if (prepare)
                Object.defineProperty(Error, "prepareStackTrace", prepare);
            else
                delete Error.prepareStackTrace;
        }
        if (!Array.isArray(sites))
            return false;
        for (const site of sites) {
            if (site.isEval())
                return false;
            const file = site.getFileName();
            if (typeof file !== "string" || file.startsWith("node:"))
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
        if (readByPackage(above))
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
    // The last segment of each measured file a tool rewrote: a path that
    // ends otherwise is none of them, and is read as it is without working
    // out where it is (every module a process requires is read through here).
    const names = new Set([...authored].map((file) => file.slice(file.lastIndexOf("/") + 1)));
    const lastSegment = (target) => {
        const at = Math.max(target.lastIndexOf("/"), target.lastIndexOf("\\"));
        return target.slice(at + 1);
    };
    const asAuthored = (target, above) => {
        if (typeof target !== "string" && !(target instanceof URL))
            return target;
        if (typeof target === "string") {
            const name = lastSegment(target);
            // `.` and `..` name a directory resolve() works out.
            if (name !== "." && name !== ".." && name !== "" && !names.has(name))
                return target;
        }
        const inside = local(target);
        return inside !== undefined && authored.has(inside) && readByTest(above)
            ? authoredText(inside)
            : target;
    };
    fs.readFileSync = function readFileSync(target, ...rest) {
        return Reflect.apply(readSync, this, [asAuthored(target, readFileSync), ...rest]);
    };
    fs.readFile = function readFile(target, ...rest) {
        return Reflect.apply(readCallback, this, [asAuthored(target, readFile), ...rest]);
    };
    fs.promises.readFile = function readFile(target, ...rest) {
        return Reflect.apply(readPromise, this, [asAuthored(target, readFile), ...rest]);
    };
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
    // file is looked at as before. They are taken as the process starts, not
    // on the first `vm` call that needs them: left to then, a Vite build on
    // Node 22 that never made one took 2.5% more instructions.
    const lengths = (() => {
        const directory = process.env.SUPERCOV_COMPILE_CACHE;
        const kept = directory
            ? resolve(directory, `authored-lengths-${listName(authored)}.json`)
            : undefined;
        const changed = exists(changedRoot);
        if (!changed && kept !== undefined) {
            try {
                return new Set(JSON.parse(String(Reflect.apply(readSync, fs, [kept, "utf8"]))));
            }
            catch { }
        }
        const found = new Set();
        for (const file of authored) {
            try {
                found.add(fs.statSync(changed ? authoredText(file) : resolve(authoredRoot, file)).size);
            }
            catch { }
        }
        if (!changed && kept !== undefined) {
            try {
                writeFileWhole(kept, JSON.stringify([...found]));
            }
            catch { }
        }
        return found;
    })();
    // The copy to run for `code`: itself when it is already instrumented.
    const copyOf = (code) => {
        if (typeof code !== "string")
            return undefined;
        if (code.includes("__SUPERCOV_DIRECT_RUNTIME__"))
            return code;
        if (!lengths.has(Buffer.byteLength(code)))
            return undefined;
        if (byText === undefined) {
            byText = new Map();
            for (const file of authored) {
                try {
                    byText.set(String(Reflect.apply(readSync, fs, [authoredText(file), "utf8"])), resolve(roots[0], file));
                }
                catch { }
            }
        }
        const copy = byText.get(code);
        if (copy === undefined)
            return undefined;
        try {
            const instrumented = String(Reflect.apply(readSync, fs, [copy, "utf8"]));
            return instrumented.includes("__SUPERCOV_DIRECT_RUNTIME__") ? instrumented : undefined;
        }
        catch {
            return undefined;
        }
    };
    const withRuntime = (context) => {
        if (context === null || (typeof context !== "object" && typeof context !== "function"))
            return;
        if (Object.prototype.hasOwnProperty.call(context, "__SUPERCOV_DIRECT_RUNTIME__"))
            return;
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
    };
    const { runInContext, runInNewContext } = virtualMachine;
    virtualMachine.runInContext = function runInContextMeasured(code, context, ...rest) {
        const copy = copyOf(code);
        if (copy === undefined)
            return Reflect.apply(runInContext, this, [code, context, ...rest]);
        withRuntime(context);
        return Reflect.apply(runInContext, this, [copy, context, ...rest]);
    };
    virtualMachine.runInNewContext = function runInNewContextMeasured(code, context, ...rest) {
        const copy = copyOf(code);
        if (copy === undefined)
            return Reflect.apply(runInNewContext, this, [code, context, ...rest]);
        const sandbox = context ?? {};
        withRuntime(sandbox);
        return Reflect.apply(runInNewContext, this, [copy, sandbox, ...rest]);
    };
}
// Workers are independent Node processes and an explicit `execArgv: []`
// otherwise strips the preload that supplies the isolated runtime. Preserve
// every user option while adding exactly one Supercov import.
const workerThreads = Module._load("node:worker_threads", undefined, false);
const NativeWorker = workerThreads.Worker;
const registerArgument = `--import=${new URL("./register.mjs", import.meta.url).href}`;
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
            workerEntrypoint = `import(${JSON.stringify(new URL("./register.mjs", import.meta.url).href)}).then(() => {\n${filename}\n}).catch(error => queueMicrotask(() => { throw error; }));`;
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
syncBuiltinESMExports();
// NODE_OPTIONS reaches commands launched through npm scripts. When that child
// is Vitest, replace its config with our generated merging config before the
// CLI parses argv. This is what makes `supercov -- npm test` work
// without editing package scripts, Vitest configs, setup files, or test imports.
const generatedPlaywrightConfig = process.env.SUPERCOV_GENERATED_PLAYWRIGHT_CONFIG;
const entrypoint = process.argv[1]?.replaceAll("\\", "/") ?? "";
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
if (NODE_COVERAGE_FILTERS) {
    const compile = Module.prototype._compile;
    Module.prototype._compile = function _compile(content, filename, ...rest) {
        return Reflect.apply(compile, this, [mapToCopy(content, filename), filename, ...rest]);
    };
}
const playwrightTarget = process.env.SUPERCOV_PLAYWRIGHT_MODULE;
const projectRoot = process.env.SUPERCOV_PROJECT_ROOT?.replaceAll("\\", "/").replace(/\/$/, "");
const nodeTestWrapper = new URL("./nodeTest.mjs", import.meta.url).href;
const nodeAssertWrapper = new URL("./nodeAssert.mjs", import.meta.url).href;
const nodeAssertStrictWrapper = new URL("./nodeAssertStrict.mjs", import.meta.url).href;
const isPlaywrightEntrypoint = /\/(?:node_modules\/\.bin\/playwright|node_modules\/(?:@playwright\/test|playwright)\/(?:cli\.js|.*\/program\.js))$/.test(entrypoint);
const isJestEntrypoint = /\/node_modules\/(?:\.bin\/jest|(?:jest|jest-cli)\/bin\/jest\.js)$/.test(entrypoint);
if (generatedPlaywrightConfig && isPlaywrightEntrypoint) {
    process.env.SUPERCOV_INSIDE_PLAYWRIGHT = "1";
    // Every process the runner starts inherits SUPERCOV_INSIDE_PLAYWRIGHT, the
    // app server and each mock server too, and loading the wrapper cost each of
    // them 190 ms before its first line: a server Playwright waits on missed its
    // first look, about 4 s a run. The runner's children are marked as not test
    // workers, and the launch supervisor marks the ones it forks from its worker
    // entry as workers, so only those load the wrapper.
    process.env.SUPERCOV_PLAYWRIGHT_WORKER = "0";
}
// Linters, formatters and type checks read the project to judge it, not to
// run it. The workspace holds rewritten copies, and ESLint failed semver,
// js-yaml and picomatch on code nobody wrote ("Strings must use singlequote",
// "'globalThis' is not defined"), Supercov's own .supercov/*.mjs included.
// Such a process reads every rewritten file as its author wrote it, and no
// directory listing in the workspace shows .supercov.
const analysisTools = "eslint|eslint_d|prettier|standard|semistandard|ts-standard|xo|jshint|tslint";
const isAnalysisEntrypoint = new RegExp(`/node_modules/(?:\\.bin/(?:${analysisTools})$|(?:${analysisTools})/)`).test(entrypoint) ||
    (/\/node_modules\/(?:\.bin\/(?:tsc|vue-tsc)$|(?:typescript|vue-tsc)\/bin\/)/.test(entrypoint) &&
        process.argv.includes("--noEmit"));
if (isAnalysisEntrypoint)
    installAuthoredSourceView();
// `next build` type-checks in a worker of its own instead of running tsc. A
// probe in a condition stops TypeScript narrowing through it, so an inferred
// return type widens, and a file outside the source roots that calls the
// function fails the build on code nobody wrote ("'client' is possibly
// 'null'"). Only that worker gets the authored view: the bundler, and `next
// dev`, which sets TypeScript up in its main process, must read the copies.
else if (/\/node_modules\/next\/dist\/compiled\/jest-worker\/processChild\.js$/.test(entrypoint) ||
    (!workerThreads.isMainThread && /\/node_modules\/(?:\.bin\/next$|next\/dist\/)/.test(entrypoint))) {
    const compile = Module.prototype._compile;
    let installed = false;
    Module.prototype._compile = function _compile(content, filename, ...rest) {
        if (!installed && /[\\/]next[\\/]dist[\\/]lib[\\/]verify-typescript-setup\.js$/.test(filename)) {
            installed = true;
            installAuthoredSourceView();
        }
        return Reflect.apply(compile, this, [content, filename, ...rest]);
    };
}
// A runner prints a failure with the files it names read from disk, and with
// their paths relative to its root. Both are the copy's: the code under a
// frame was Supercov's, and a file whose map names the project's own (so that
// a Node stack trace reads as the project's) printed as
// `../../../../src/crypto.js:10:11`. A runner's own printing reads a
// rewritten file as the text it was rewritten from, and names it as it lies
// in the copy. What runs is read as it is.
//
// Jest keeps the function it reads with from before any test loads, so its
// processes are set up here, when they start. Its setup file and Vitest's
// reporter ask again, which is what a process that only turns out to run a
// suite gets.
const failureOutput = { readers: [], installed: false };
process.__SUPERCOV_FAILURE_OUTPUT__ ??= function supercovFailureOutput(runner) {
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
    let rewritten;
    const copies = (() => {
        const copy = fileURLToPath(new URL("../../", import.meta.url));
        try {
            return [...new Set([copy, `${realpathSync(copy)}${sep}`])];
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
        if (rewritten === undefined) {
            try {
                rewritten = new Set(JSON.parse(readFileSync(new URL("./authored-sources.json", import.meta.url), "utf8")));
            }
            catch {
                rewritten = new Set();
            }
        }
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
    const kept = (name, file) => fileURLToPath(new URL(`./${name}/${file}`, import.meta.url));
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
    syncBuiltinESMExports();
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
};
// source-map-support is ts-node's, loaded when ts-node is: by a runner's own
// `--require`, after this file, or by Node's, before it.
{
    const adopt = () => {
        process.__SUPERCOV_FAILURE_OUTPUT__();
        failureOutput.adopt?.();
    };
    if (globalThis[Symbol.for("source-map-support/sharedData")])
        adopt();
    const load = Module._load;
    // Every require comes through here: the three arguments Node's own takes,
    // passed on as they came, with no list made of them.
    Module._load = function supercovSourceMapSupportLoad(request, parent, isMain) {
        const loaded = load.call(this, request, parent, isMain);
        if (typeof request === "string" && request.includes("source-map-support"))
            adopt();
        return loaded;
    };
}
// Jest itself prints from here on. Any other process is Jest's from the
// moment it loads Jest: a worker of its, or a tool that runs Jest in its own
// process (`require("jest").run()`, as react-scripts and Vue's CLI do), where
// a failure in a single test file still printed the line Supercov had
// wrapped. A worker of another tool's (a bundler minifies in the same kind
// of process) never loads it.
if (isJestEntrypoint)
    process.__SUPERCOV_FAILURE_OUTPUT__("jest");
// tap prints from the process its command starts, and from each test's own.
else if (process.env.TAP_CHILD_ID || /\/node_modules\/(?:\.bin\/tap$|tap\/|@tapjs\/run\/)/.test(entrypoint))
    process.__SUPERCOV_FAILURE_OUTPUT__("tap");
else {
    const jest = /(?:^|[\\/])(?:jest|jest-cli|@jest[\\/]core|jest-runner)(?:[\\/]|$)/;
    const load = Module._load;
    let loaded = false;
    Module._load = function supercovJestLoad(request, parent, isMain) {
        if (!loaded && typeof request === "string" && request.includes("jest") && jest.test(request)) {
            loaded = true;
            process.__SUPERCOV_FAILURE_OUTPUT__("jest");
        }
        return load.call(this, request, parent, isMain);
    };
}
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
{
    const copy = fileURLToPath(new URL("../../", import.meta.url));
    const copies = [...new Set([copy, (() => {
                try {
                    return `${realpathSync(copy)}${sep}`;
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
    // the sources as their authors wrote them (`installAuthoredSourceView`
    // above), switches and all left out, so it checks the checkout the
    // measured run built already. It took 12 s of a 30 s build, in every job
    // of a pass split across jobs. A measured run still checks: whether its
    // command passes is the project's.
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
    const compile = Module.prototype._compile;
    Module.prototype._compile = function _compile(content, filename, ...rest) {
        if (typeof content === "string" && typeof filename === "string") {
            if (filename.endsWith("log.js") &&
                /[\\/]next[\\/]dist[\\/]build[\\/]output[\\/]log\.js$/.test(filename)) {
                content = append(content, quieted);
            }
            else if (filename.endsWith("config.js") &&
                /[\\/]next[\\/]dist[\\/]server[\\/]config\.js$/.test(filename)) {
                content = append(content, `${widened}${unchecked}`);
            }
        }
        return Reflect.apply(compile, this, [content, filename, ...rest]);
    };
}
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
        copies.push(realpathSync(copyRoot));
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
{
    const compile = Module.prototype._compile;
    Module.prototype._compile = function _compile(content, filename, ...rest) {
        if (typeof content === "string" && typeof filename === "string" && filename.endsWith("index.js")) {
            if (sendAsProject && SEND.test(filename))
                content = `${content}\n${sendAsProject}`;
            else if (/[\\/]jest-runtime[\\/]build[\\/]index\.js$/.test(filename)) {
                for (const [name, value] of [["__SUPERCOV_JEST_MODULE__", jestModule], ["__SUPERCOV_PARSED_MAPPINGS__", parsedMappings]])
                    Object.defineProperty(process, name, { configurable: true, enumerable: false, writable: true, value });
                content = `${content}\n${jestRuntime}`;
            }
        }
        return Reflect.apply(compile, this, [content, filename, ...rest]);
    };
}
function installAuthoredSourceView() {
    let authored;
    try {
        authored = new Set(JSON.parse(readFileSync(new URL("./authored-sources.json", import.meta.url), "utf8")));
    }
    catch {
        authored = new Set();
    }
    const authoredRoot = fileURLToPath(new URL("./.authored/", import.meta.url));
    // What a tool of the command wrote to a rewritten file: `--fix`, `--write`.
    const changedRoot = fileURLToPath(new URL("./.changed/", import.meta.url));
    const workspace = fileURLToPath(new URL("../../", import.meta.url));
    const roots = [...new Set([workspace, (() => {
                try {
                    return realpathSync(workspace);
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
    syncBuiltinESMExports();
}
// Jest's and Vitest's thresholds are dropped from the configurations Supercov
// hands them, which call this too.
process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__ ??= noteSkippedCoverageThresholds;
const coverageTool = /\/node_modules\/(?:\.bin\/(c8|nyc)|(c8|nyc)\/bin\/(?:c8|nyc)\.js)$/.exec(entrypoint);
if (coverageTool)
    skipCoverageThresholds(coverageTool[1] ?? coverageTool[2]);
if (/\/node_modules\/(?:\.bin\/karma|karma\/bin\/karma)$/.test(entrypoint))
    skipKarmaCoverageCheck();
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
        const toolRequire = Module.createRequire(realpathSync(process.argv[1]));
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
// A handler for `.ts` in the CommonJS loader that is not Node's own is a
// transpiler's require hook: ts-node/register, @swc/register and the like.
// It was there before this preload, and it is how the project's TypeScript
// loads. Any `--import` sends the entry point through the module loader
// instead, where such a file is read as an ES module and the hook never
// sees it; the loader is told so it can hand those files back.
const typescriptHandler = Module._extensions[".ts"];
// The tests a process serves reach the project files it loaded and read: a
// mock server a suite starts, the app server. Where SUPERCOV_SUPPORT_DIR is
// set this process notes them in a file of its own, which the loader adds
// its modules to and the runtime the tests the process served; a change to
// one of those files then affects those tests alone (`tests affected`,
// `merge`).
const supportDirectory = process.env.SUPERCOV_SUPPORT_DIR;
let supportFile;
if (supportDirectory) {
    supportFile = path.join(supportDirectory, `${process.pid}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}.jsonl`);
    // This process's own, not a parent's it inherited.
    process.env.__SUPERCOV_SUPPORT_FILE = supportFile;
    try {
        fs.mkdirSync(supportDirectory, { recursive: true });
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
            fs.appendFileSync(supportFile, `${JSON.stringify({ read: file })}\n`);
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
    syncBuiltinESMExports();
}
// A file a test asked for by its path that Node did not find in the copy:
// the copy leaves out build output, and a test that loads `../dist/x.js` an
// earlier build made fails as a missing module. Noted where
// SUPERCOV_MISSING_LOADS names, here for `require` and in the loader for
// `import`, so the run can say which file the copy lacks and why.
const missingFile = process.env.SUPERCOV_MISSING_LOADS;
if (missingFile) {
    const copyRoot = process.env.SUPERCOV_PROJECT_ROOT;
    // A file of the checkout the copy was made from, reached by the
    // checkout's own path (a link in node_modules to the package, a path the
    // environment names), is loaded from the copy, where the run measures
    // it; one the copy lacks is noted. `resolve-loader.mjs` says why, and
    // does the same for `import`.
    const checkout = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;
    const checkoutRoots = [];
    if (checkout && copyRoot && checkout !== copyRoot) {
        checkoutRoots.push(checkout);
        try {
            const real = realpathSync(checkout);
            if (real !== checkout)
                checkoutRoots.push(real);
        }
        catch {
            // As named.
        }
    }
    const roots = checkoutRoots.map((root) => root.replace(/[\\/]$/, "") + sep);
    // Every dependency's real path is in the checkout too: told apart by
    // its first few characters, before anything else is done with it.
    const NESTED = `${sep}node_modules${sep}`;
    const inCopy = (file) => {
        const root = roots.find((root) => file.startsWith(root));
        if (!root ||
            file.startsWith("node_modules", root.length) ||
            file.startsWith(`.supercov${sep}`, root.length) ||
            file.includes(NESTED, root.length))
            return file;
        const relative = file.slice(root.length);
        const copied = resolve(copyRoot, relative);
        if (fs.existsSync(copied))
            return copied;
        try {
            fs.appendFileSync(missingFile, `${JSON.stringify({ outside: file })}\n`);
        }
        catch {
            // Not noted: the run says nothing of it, as before.
        }
        return file;
    };
    const resolveFilename = Module._resolveFilename;
    Module._resolveFilename = function supercovNotedResolve(request, parent, ...rest) {
        try {
            const resolved = resolveFilename.call(this, request, parent, ...rest);
            return roots.length && typeof resolved === "string" ? inCopy(resolved) : resolved;
        }
        catch (error) {
            if (error?.code === "MODULE_NOT_FOUND" && copyRoot && /^(?:\.{1,2}[\\/]|[\\/])/.test(request)) {
                try {
                    const file = resolve(parent?.filename ? dirname(parent.filename) : process.cwd(), request);
                    const inside = file.startsWith(copyRoot + sep) ? file.slice(copyRoot.length + 1) : undefined;
                    if (inside && !inside.startsWith(`.supercov${sep}`) && !inside.split(sep).includes("node_modules"))
                        fs.appendFileSync(missingFile, `${JSON.stringify({ missing: file })}\n`);
                }
                catch {
                    // Not noted: the run says nothing of it, as before.
                }
            }
            throw error;
        }
    };
}
const loaderData = {
    typescriptRequireHook: typeof typescriptHandler === "function" && typescriptHandler.name !== "loadTS",
    supportFile,
    missingFile,
};
// Where Node can (22.15, 23.5), the hooks run in this thread. Off it, every
// Node process started a thread of its own and compiled a module loader
// there, and each import and require waited on a message to it: on a Next.js
// app's Vitest suite on one worker, a third of the time a measured run added.
if (typeof Module.registerHooks === "function") {
    const hooks = await import("./resolve-loader.mjs");
    hooks.initialize(loaderData);
    // While a resolve hook is registered, Node resolves each `require` that
    // misses its cache by way of URLs: the parent's path and the result made
    // into URLs and the result back into a path, for every require and every
    // built-in, before and after our hook, which passes every `require` on
    // as it came (its CommonJS work -- missing files, node:test, Playwright --
    // is done by the `Module._load` and `Module._resolveFilename` wrappers
    // above). On a Vitest suite that was about 2 s of CPU. Node takes the
    // plain path when no resolve hook is registered at the moment a require
    // resolves, so ours is taken off for that moment and put back before any
    // code can run: when the module's source is loaded (every file Node
    // reads for `require`, an ES module among them), when a module compiles
    // (a transpiler's own handler too), and when the require returns. An
    // `import` resolves only while code runs, so it always finds the hook.
    // Once anything else registers hooks of its own, ours stays where it is,
    // so the order of every hook is as registered.
    const sharedTypes = process.env.SUPERCOV_NODE_TYPES && Module.createRequire(import.meta.url)("./nodeTypes.cjs").reader();
    const registerHooks = Module.registerHooks;
    let resolveHooks = registerHooks({ resolve: hooks.resolveSync });
    let resolveRegistered = true;
    let resolveOffDuringRequire = true;
    const resolveBack = () => {
        if (!resolveRegistered) {
            resolveHooks = registerHooks({ resolve: hooks.resolveSync });
            resolveRegistered = true;
        }
    };
    registerHooks({
        load(url, context, nextLoad) {
            resolveBack();
            const loaded = hooks.loadSync(url, context, nextLoad);
            if (sharedTypes && resolveOffDuringRequire && loaded.format === "module-typescript")
                return sharedTypes(url, loaded);
            return loaded;
        },
    });
    Module.registerHooks = function (...args) {
        resolveBack();
        resolveOffDuringRequire = false;
        return Reflect.apply(registerHooks, this, args);
    };
    const loadRequired = Module._load;
    Module._load = function supercovPlainResolve(request, parent, isMain) {
        if (resolveRegistered && resolveOffDuringRequire) {
            resolveHooks.deregister();
            resolveRegistered = false;
        }
        try {
            return loadRequired.call(this, request, parent, isMain);
        }
        finally {
            resolveBack();
        }
    };
    const compileRequired = Module.prototype._compile;
    Module.prototype._compile = function _compile(...args) {
        resolveBack();
        return Reflect.apply(compileRequired, this, args);
    };
    syncBuiltinESMExports();
    // Playwright compiles ES modules in the hooks thread its own loader
    // starts, which these hooks no longer reach: the cache patch goes to that
    // thread by itself, ahead of the first module anyone registers off this
    // one, which is what starts it. Supercov names the cache for every run,
    // and registering it unasked started the thread in every Node process --
    // a Vitest worker -- and sent each of its imports through it.
    if (process.env.PWTEST_CACHE_DIR) {
        const registerOffThread = Module.register;
        let cacheThreadRegistered = false;
        Module.register = function (...args) {
            if (!cacheThreadRegistered) {
                cacheThreadRegistered = true;
                registerOffThread.call(this, new URL("./playwrightCacheThread.mjs", import.meta.url));
            }
            return registerOffThread.apply(this, args);
        };
        syncBuiltinESMExports();
    }
}
else {
    register(new URL("./resolve-loader.mjs", import.meta.url), { data: loaderData });
}
if (process.env.SUPERCOV_DEBUG === "1") {
    console.error("[supercov] preload", { entrypoint });
}
await adaptRunnerEntry(entrypoint);
if ((isJestEntrypoint || process.env.JEST_WORKER_ID) && process.env.SUPERCOV_EVIDENCE_DIR) {
    // Jest evaluates instrumented modules in its own module system, past the
    // loader hook that imports the runtime on first use elsewhere, and
    // jest-environment-node exposes to each test's sandbox only the globals
    // the outer process held when that class loaded. The Jest process and
    // each of its workers (JEST_WORKER_ID) therefore load the runtime first;
    // without this, a suite with more than one test file failed on every
    // instrumented module's first line inside the workers.
    globalThis.__SUPERCOV_DIRECT_RUNTIME__ ??= await import("./runtime.mjs");
    process.__SUPERCOV_DIRECT_RUNTIME__ ??= globalThis.__SUPERCOV_DIRECT_RUNTIME__;
}
if (isJestEntrypoint && process.env.SUPERCOV_EVIDENCE_DIR) {
    // Jest reads one configuration. Ours (jest.config.mjs) reads the user's
    // the way Jest would and adds the adapter and reporter; an explicit
    // --config on the command line reaches it through the environment.
    const generatedJestConfig = fileURLToPath(new URL("./jest.config.mjs", import.meta.url));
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
            // jest.config.mjs leaves out (see the coverage tools above).
            const valued = !argument.includes("=") && process.argv[index + 1]?.startsWith("{");
            process.argv.splice(index, valued ? 2 : 1);
            index -= 1;
            process.__SUPERCOV_SKIPPED_COVERAGE_THRESHOLDS__("Jest");
        }
    }
    process.argv.push("--config", generatedJestConfig);
}
if (generatedPlaywrightConfig &&
    isPlaywrightEntrypoint) {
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
    process.argv.push("--config", generatedPlaywrightConfig);
    // A strong pass spreads its serial spec files over every invocation of
    // Playwright that names spec files (playwrightStrong.mjs).
    if (process.env.SUPERCOV_STRONG_PLAN) {
        const strong = await import(__rewriteRelativeImportExtension(new URL("./playwrightStrong.mjs", import.meta.url)));
        const spread = strong.spreadSerialFiles(process.argv, projectRoot ?? process.cwd());
        if (spread.length)
            console.log(`[supercov] strong pass: ${spread.length} spec file(s) with a serial describe run in this invocation too, each taking its own mutants of them: ${spread.join(", ")}`);
    }
}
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
const isPlaywrightProcess = /\/node_modules\/(?:@playwright\/test|playwright)\//.test(entrypoint);
const mayBePlaywrightWorker = process.env.SUPERCOV_PLAYWRIGHT_WORKER !== "0" || isPlaywrightProcess;
if (process.env.SUPERCOV_CJS_INTERCEPT === "1" &&
    process.env.SUPERCOV_INSIDE_PLAYWRIGHT === "1" &&
    (isPlaywrightEntrypoint || mayBePlaywrightWorker) &&
    process.env.SUPERCOV_INSIDE_VITEST !== "1" &&
    process.env.VITEST !== "true") {
    const target = playwrightTarget ?? "@playwright/test";
    const projectRoot = process.env.SUPERCOV_PROJECT_ROOT;
    const originalPlaywrightConfig = process.env.SUPERCOV_ORIGINAL_PLAYWRIGHT_CONFIG
        ?.replaceAll("\\", "/");
    const wrapper = await import(__rewriteRelativeImportExtension(new URL("./playwright.mjs", import.meta.url)));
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
    // resolve-loader.mjs tells it for an ES module.
    const fromDependency = (parentFile) => target === "@playwright/test" &&
        parentFile.includes("/node_modules/") && !parentFile.includes("/.supercov/node_modules/") &&
        !/\/node_modules\/(?:@playwright\/[^/]+|playwright|playwright-core)\//.test(parentFile);
    const originalLoad = Module._load;
    Module._load = function supercovLoad(request, parent, isMain) {
        const parentFile = parent?.filename?.replaceAll("\\", "/");
        const normalizedRoot = projectRoot
            ?.replaceAll("\\", "/")
            .replace(/\/$/, "");
        const generatedRoot = normalizedRoot
            ? `${normalizedRoot}/.supercov/`
            : undefined;
        const belongsToProject = Boolean(parentFile) &&
            (!parentFile.includes("/node_modules/") || fromDependency(parentFile)) &&
            parentFile !== originalPlaywrightConfig &&
            (!generatedRoot || !parentFile.startsWith(generatedRoot)) &&
            (fromDependency(parentFile) || (normalizedRoot
                ? parentFile.startsWith(`${normalizedRoot}/`)
                : parentFile.includes("/tests/")));
        if (request === target && belongsToProject)
            return commonjsWrapper;
        return originalLoad.call(this, request, parent, isMain);
    };
}
// CJS test files receive the same node:test adapter as ESM files. The adapter
// itself imports the native built-in from Supercov's generated directory,
// which is never redirected, so recursion is impossible. A dependency gets the
// node:test adapter too, as it can register its users' tests
// (resolve-loader.mjs); `assert` is redirected for the project's files only.
if (process.env.SUPERCOV_CJS_INTERCEPT === "1") {
    const entrypointBelongsToProject = Boolean(projectRoot && entrypoint.startsWith(`${projectRoot}/`));
    const runnerCanLoadProjectCode = entrypointBelongsToProject ||
        entrypoint === "" ||
        process.env.SUPERCOV_INSIDE_VITEST === "1" ||
        (process.env.SUPERCOV_INSIDE_PLAYWRIGHT === "1" && !isPlaywrightEntrypoint);
    if (!runnerCanLoadProjectCode) {
        // Package-manager and Playwright coordinator processes propagate the
        // preload to their children but never evaluate project test modules.
        // Their worker/child entrypoints install these synchronous CJS hooks.
        // Avoid paying to import three runner adapters in every launcher.
    }
    else {
    // Node's module mocks keep the CJS resolver they find when node:test first
    // loads (`const { _resolveFilename } = Module` in its mock loader). This
    // preload runs before the command's own `--import`s, so loading node:test
    // here handed the mock loader the resolver from before `--import tsx`
    // mapped tsconfig paths: every `@/` import failed in a test that mocked a
    // module. Where Node requires an ES module without a warning, each adapter
    // loads on its first request instead, after every preload; elsewhere, as
    // before, now.
    const [major, minor] = process.versions.node.split(".").map(Number);
    const lazily = process.features?.require_module === true &&
        (major > 23 || (major === 23 && minor >= 5) || (major === 22 && minor >= 13) || (major === 20 && minor >= 19));
    const requireAdapter = Module.createRequire(import.meta.url);
    const adapters = new Map();
    const shapes = [
        ["test", nodeTestWrapper, (module) => module.test],
        ["assert", nodeAssertWrapper, (module) => module.default],
        ["assert/strict", nodeAssertStrictWrapper, (module) => module.default],
    ];
    const adapter = (name) => {
        if (!adapters.has(name)) {
            const [, url, main] = shapes.find(([shape]) => shape === name);
            const module = requireAdapter(fileURLToPath(url));
            adapters.set(name, Object.assign(main(module), module));
        }
        return adapters.get(name);
    };
    if (!lazily) {
        for (const [name, url, main] of shapes) {
            const module = await import(__rewriteRelativeImportExtension(url));
            adapters.set(name, Object.assign(main(module), module));
        }
    }
    const originalLoad = Module._load;
    const redirected = new Set(["test", "node:test", "assert", "node:assert", "assert/strict", "node:assert/strict"]);
    Module._load = function supercovNodeTestLoad(request, parent, isMain) {
        // Every require comes here, cached or not, thousands in a test
        // worker: only these six names are redirected, and nothing else is
        // looked at for any other.
        if (!redirected.has(request))
            return originalLoad.call(this, request, parent, isMain);
        const parentFile = parent?.filename?.replaceAll("\\", "/");
        const belongsToProject = Boolean(projectRoot &&
            parentFile?.startsWith(`${projectRoot}/`) &&
            !parentFile.includes("/node_modules/") &&
            !parentFile.startsWith(`${projectRoot}/.supercov/`));
        if (process.env.SUPERCOV_DEBUG === "1" &&
            (request === "node:test" || request === "test"))
            console.error("[supercov] node:test CJS request", { parentFile, projectRoot, belongsToProject });
        if ((request === "test" && belongsToProject) ||
            (request === "node:test" && parentFile && !parentFile.includes("/.supercov/node_modules/")))
            return adapter("test");
        if (["assert", "node:assert", "assert/strict", "node:assert/strict"].includes(request) &&
            belongsToProject)
            return adapter(request.endsWith("/strict") ? "assert/strict" : "assert");
        return originalLoad.call(this, request, parent, isMain);
    };
    }
}
