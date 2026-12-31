"use strict";
// What a Node process of a measured command does before the program's own
// code (register.mjs, `--import`). A suite can start hundreds of processes that
// work for a few milliseconds each, so only what a process always needs is
// here; the rest is in files that load when something first needs them.
const { sep } = require("node:path");
const { pathToFileURL } = require("node:url");
const { askBuiltin, askEveryBuiltin, builtin, commandSummary, hidesBuiltins, installRuntime, isNpm, isURL, leaveAtOnce, maps, measuredFiles, modules, noteListeners, onBuiltin, own: compiled, part, programLoad, recordExecution, registerHooks, required, setRuntime, setup, writeNodeTestProcessTime, writePlaywrightCacheWhole } = require("./processStart.cjs");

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
    const root = env.SUPERCOV_PROJECT_ROOT?.replaceAll("\\", "/");
    const projectRoot = root?.endsWith("/") ? root.slice(0, -1) : root;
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
    const ownMapsFlag = (env.NODE_OPTIONS ?? "").split(" ").filter((option) => option === "--enable-source-maps").length === 1 &&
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
    setup.underway = true;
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
            const url = isURL(target);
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
    // Linters and formatters read the project to judge it, not to run it: such
    // a process sees every file as its author wrote it (authoredView.cjs). So
    // do the two others measured to say something else of the copy. `tsc` both
    // judges and compiles (typeChecks.cjs).
    if (installed &&
        /\/node_modules\/(?:\.bin\/)?(?:eslint|eslint_d|prettier|standard|semistandard|ts-standard|xo|jshint|tslint|type-coverage|depcruise|dependency-cruiser?)(?:\/|$)/.test(entrypoint))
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
    // Vitest's own server, and each of its projects', by the configuration
    // Supercov hands it.
    process.__SUPERCOV_SERVE_FROM_COPY__ ??= (server) => part("./frameworks.cjs").serveFromCopy(server);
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
    // inspected to the same depth, so discovery does not depend on which
    // reference to a shared object comes first.
    //
    // The walk reads an object's first 200 own keys. `Reflect.ownKeys` lists all
    // of them, a string per index first: an exported Buffer or table of tens of
    // thousands of entries cost a process milliseconds to drop all but 200. Own
    // keys list indices first, ascending, so these two answer without the list:
    // a typed array of 200 or more holds numbers at its first 200 keys, which the
    // walk passes over; an array (not a proxy, whose traps the list would run)
    // with its first 200 indices present has exactly those as its first keys.
    const EXPORT_KEY_LIMIT = 200;
    let firstIndexKeys;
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
                return firstIndexKeys ??= Array.from({ length: EXPORT_KEY_LIMIT }, (_, index) => String(index));
        }
        return Reflect.ownKeys(object);
    }
    const exportedDepth = new WeakMap();
    function inspectExports(value, depth = 0) {
        const callable = typeof value === "function";
        // Only a function can itself be a builder. At the last level
        // there are no children to inspect or remember for other objects.
        if (!callable && (depth === 2 || value === null || typeof value !== "object"))
            return;
        const object = value;
        const previous = exportedDepth.get(object);
        if (previous !== undefined && previous <= depth)
            return;
        exportedDepth.set(object, depth);
        if (callable && previous === undefined) {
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
            return named ? required(request, parent, exports) : exports;
        }
        finally {
            resolveBack();
        }
    };
    // Some packages get code of Supercov's added as they compile (frameworks.cjs).
    const ADDED_TO = /[\\/](?:next[\\/]dist[\\/](?:build[\\/]output[\\/]log|server[\\/]config|lib[\\/]verify-typescript-setup)|send[\\/]index|jest-resolve[\\/]build[\\/](?:index|resolver)|jest-runtime[\\/]build[\\/]index|(?:typescript|@typescript[\\/]old)[\\/]lib[\\/]_?tsc)\.js$/;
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
            hidesBuiltins();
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
    setup.underway = false;
    Module.syncBuiltinESMExports();
    if (env.SUPERCOV_DEBUG === "1") {
        console.error("[supercov] preload", { entrypoint });
    }
    // ---- The program's runner -------------------------------------------------
    if (installed || env.SUPERCOV_STRONG === "1" || env.SUPERCOV_STRONG_JOB || env.TAP_CHILD_ID ||
        ["/vitest", "/vitest.js", "/vitest.mjs", "/tsc", "/tsgo"].some((name) => entrypoint.endsWith(name)))
        await part("./runnerEntry.cjs").adaptRunnerEntry(entrypoint);
    // A test file `node --test` runs, or a program one of its tests starts.
    if (env.NODE_TEST_CONTEXT && env.SUPERCOV_EVIDENCE_DIR && entrypoint) {
        const timed = env.NODE_TEST_CONTEXT === "child-v8" && !env.SUPERCOV_STRONG;
        const runId = env.SUPERCOV_RUN_ID;
        let endTopLevel;
        noteListeners();
        process.once("exit", function supercovEnds(code) {
            if (timed)
                writeNodeTestProcessTime(entrypoint, uptime() * 1e3, part("./runtime.mjs").flushBufferedBackgroundEvidence(runId));
            endTopLevel?.(code);
            leaveAtOnce(code);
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
    compiled?.keepAtExit?.();
};
