"use strict";
// Where an `import` leads in a measured process, and what a `require` that
// found nothing was looking for. register.mjs registers these hooks in the
// thread that loads modules where Node can, and in one of their own where it
// cannot (resolve-loader.mjs).
const Module = require("node:module");
const fs = require("node:fs");
const { dirname, resolve: resolvePath, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const util = require("node:util");
const { askBuiltin, builtin, files, heldFile, isMeasured, maps, onBuiltin, part, sizesOf } = require("./processStart.cjs");
const { registerHooks } = Module;
const { appendFileSync, closeSync, existsSync, fstatSync, mkdirSync, openSync, readFileSync, readSync, realpathSync, renameSync, writeFileSync } = files;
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
// The configuration Playwright reads here (playwrightEntry.cjs), as a URL.
let config = {};
function configURL() {
    const { SUPERCOV_PLAYWRIGHT_OWN_CONFIG: own, SUPERCOV_ORIGINAL_PLAYWRIGHT_CONFIG: found } = process.env;
    const path = own === undefined ? found : resolvePath(PROJECT_ROOT, own);
    if (path !== config.path)
        config = { path, url: path && pathToFileURL(resolvePath(path)).href };
    return config.url;
}
const withSlash = (url) => (url.endsWith("/") ? url : `${url}/`);
const withoutSeparator = (path) => (path.endsWith("/") || path.endsWith("\\") ? path.slice(0, -1) : path);
let projectURL;
function belongsToProject(parentURL) {
    if (!parentURL || parentURL.includes("/node_modules/"))
        return false;
    // Never redirect the original config while Playwright is synchronously
    // loading it. Test modules still need the ESM redirect because Playwright's
    // transform path does not consistently pass through Module._load.
    if (parentURL === configURL())
        return false;
    if (!PROJECT_ROOT)
        return parentURL.includes("/tests/");
    // Derive the URL the way Node derives parentURL, or the two never match on
    // Windows: a hand-built `file://C:/...` is not the `file:///C:/...` that
    // pathToFileURL produces, and every project module would read as foreign.
    projectURL ??= withSlash(pathToFileURL(PROJECT_ROOT).href);
    return parentURL.startsWith(projectURL) && !parentURL.startsWith(".supercov/", projectURL.length);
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
    const local = file.slice(withoutSeparator(PROJECT_ROOT).length);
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
// (`npm link`, a workspace), a path the environment names, or a file of the
// repository that lies outside the package. What it then loads is the
// project's own build, made from source that was never instrumented: it ran,
// and no source of the run was credited. The same file in the copy is the one
// the run measures, so the load is the copy's; a file the copy does not have
// (its build was not made there) is noted, so the run can say what ran outside
// it.
const CHECKOUT = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;
// What the copy is of: the repository a package is in, or the project. Where
// that is copied to, where it is, and where in it the project is.
const [AROUND, checkoutRoots, PACKAGE] = (() => {
    if (!CHECKOUT || !PROJECT_ROOT || CHECKOUT === PROJECT_ROOT)
        return ["", [], ""];
    const copy = withoutSeparator(PROJECT_ROOT);
    const roots = [withoutSeparator(CHECKOUT)];
    try {
        const real = realpathSync(CHECKOUT);
        if (real !== roots[0])
            roots.push(real);
    }
    catch {
        // As named.
    }
    const [, around, within] = /^(.*[\\/]\.supercov[\\/]workspaces[^\\/]*[\\/][^\\/]+[\\/][^\\/]+)(.*)$/.exec(copy) ?? [];
    if (!within || !roots.every((root) => root.endsWith(within)))
        return [copy + sep, roots.map((root) => root + sep), ""];
    return [around + sep, roots.map((root) => root.slice(0, -within.length) + sep), within.slice(1) + sep];
})();
const NESTED = `${sep}node_modules${sep}`;
// The installed packages that use the project, which its copy has with it
// (dependents.rs), each by the directory it is in.
let installed;
function dependents() {
    if (!installed) {
        try {
            const { packages } = JSON.parse(readFileSync(resolvePath(PROJECT_ROOT, ".supercov/own-dependents.json"), "utf8"));
            installed = packages.map((path) => `${path.split("/").join(sep)}${sep}`).filter((path) => `${sep}${path}`.includes(NESTED));
        }
        catch {
            // No list: none was found.
            installed = [];
        }
    }
    return installed;
}
// Whether what is at `path` in the copy, outside the package's, is a copy too.
// Most of it is a link to the repository's, and so is all that is behind one.
const copies = new Map();
let realCopy;
function isCopy(path) {
    const isReal = (path) => {
        try {
            return realpathSync(path).startsWith(realCopy ??= realpathSync(AROUND) + sep);
        }
        catch {
            return false;
        }
    };
    const directory = dirname(path) + sep;
    if (!copies.has(directory))
        copies.set(directory, directory === AROUND || isReal(directory));
    return copies.get(directory) && isReal(path);
}
// The file in the copy for a file of the checkout outside it, or undefined
// for any other file. Supercov's own directory (the copy lies in it) is never
// the copy's, nor is a dependency that does not use the project: every
// dependency's real path is in the checkout too, and is told apart by its
// first few characters, before anything else is done with it.
function inCopy(file) {
    const root = checkoutRoots.find((root) => file.startsWith(root));
    if (!root)
        return undefined;
    const at = root.length;
    const isInstalled = file.startsWith(`node_modules${sep}`, at) || file.includes(NESTED, at);
    if (isInstalled
        ? !dependents().some((path) => file.startsWith(path, at))
        : file.startsWith(`${PACKAGE}.supercov${sep}`, at))
        return undefined;
    const copied = AROUND + file.slice(at);
    if (isInstalled || !file.startsWith(PACKAGE, at))
        return isCopy(copied) ? copied : undefined;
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
// The checkout's roots as URLs, and Supercov's own directory in each: a
// resolved module's URL is compared as it is, and only one in the checkout is
// made a path.
const checkoutURLs = checkoutRoots.map((root) => [root, `${root}${PACKAGE}.supercov`].map((path) => withSlash(pathToFileURL(path).href)));
function intoCopy(resolved) {
    const url = resolved?.url;
    if (typeof url !== "string")
        return resolved;
    const [root, own] = checkoutURLs.find(([root]) => url.startsWith(root)) ?? [];
    // Every dependency's real path is in the checkout too: told apart by its
    // first few characters, before the URL is made a path.
    if (!root || url.startsWith(own) || (url.includes("/node_modules/", root.length - 1) && !dependents().length))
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
    if (!RESOLVE_HOOK || nodeHas(LOADERS))
        return;
    const options = `${process.execArgv.join(" ")} ${process.env.NODE_OPTIONS ?? ""}`;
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
const NODE_COVERAGE_FILTERS = process.execArgv.some((argument) => argument.startsWith("--test-coverage-") && /^--test-coverage-(?:include|exclude)(?:=|$)/.test(argument)) &&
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
const inPackage = (name) => name.includes("node_modules") && /[\\/]node_modules[\\/]/.test(name);
// Node throws here what an import did not find in a module.
const LINKING = "node:internal/modules/esm/module_job";
// Options with which Node's debugger or its test coverage reads the maps.
// `node --test` gives each test file's process every option it has a value
// for, `--inspect-port` among them.
const READS_MAPS = ["--inspect", "--inspect-brk", "--inspect-wait", "--experimental-test-coverage"];
// Those that give Node module hooks to load a file by, in a thread of theirs.
const LOADERS = ["--loader", "--experimental-loader"];
/** Whether Node was given one of these options, on its command line or in NODE_OPTIONS. */
function nodeHas(options) {
    return [...process.execArgv, ...(process.env.NODE_OPTIONS ?? "").split(" ")].some((given) => options.includes(given.split("=", 1)[0]));
}
/**
 * Whether this process runs code it was given in place of a file: on its
 * command line (`-e`), or through its standard input.
 */
const runsGivenCode = () => process._eval !== undefined ||
    ([undefined, "-"].includes(process.argv[1]) && !process.execArgv.includes("--test"));
/** Holds this process's maps, unless something reads them where these hooks do not see it. */
function holdMaps() {
    const { prepareStackTrace: nodeStack } = Error;
    if (!LOAD_HOOK || maps.support !== Module.getSourceMapsSupport() ||
        nodeStack?.name !== "ErrorPrepareStackTrace" || process.features.typescript === "transform" ||
        process.env.NODE_V8_COVERAGE || process.env.VSCODE_INSPECTOR_OPTIONS || runsGivenCode() ||
        nodeHas(READS_MAPS))
        return false;
    const asked = () => part("./sourceMaps.cjs");
    const { findSourceMap, setSourceMapsSupport } = Module;
    const { setSourceMapsEnabled } = process;
    const { getCallSites } = util;
    maps.setSourceMapsSupport = setSourceMapsSupport;
    maps.nodeStack = nodeStack;
    maps.hooked ||= nodeHas(LOADERS);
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
// The copy's directory, with the separator after it.
const COPY = __dirname.slice(0, -".supercov/node_modules".length);
let room;
/**
 * What `splitMap` gives of the file at `path`, where Supercov wrote that and
 * nothing changed it since: its code alone is read. The map is most of the
 * file, and is there to be read when something asks for it.
 */
function readCode(path) {
    const sizes = path.startsWith(COPY) ? sizesOf(path.slice(COPY.length).split(sep).join("/")) : undefined;
    if (sizes === undefined)
        return undefined;
    const { code, whole } = sizes;
    const length = code + MAP_COMMENT.length;
    let descriptor;
    try {
        descriptor = openSync(path, "r");
        // One room for all of them, and as much of it in use as the longest is.
        if (room === undefined || room.length < length)
            room = Buffer.allocUnsafeSlow(Math.max(length, 1 << 18));
        if (fstatSync(descriptor).size !== whole || readSync(descriptor, room, 0, length, 0) !== length || room.latin1Slice(code, length) !== MAP_COMMENT)
            return undefined;
    }
    catch {
        // Node says what is wrong with it.
        return undefined;
    }
    finally {
        if (descriptor !== undefined)
            closeSync(descriptor);
    }
    return {
        code: decoded(room.subarray(0, code)),
        get map() {
            return mapAt(path, code, whole);
        },
    };
}
/** The map after the first `code` bytes of a file, or one that maps nothing where the file has another text by now. */
function mapAt(path, code, whole) {
    try {
        const bytes = readFileSync(path);
        if (bytes.length === whole && bytes.latin1Slice(code, code + MAP_COMMENT.length) === MAP_COMMENT)
            return bytes.subarray(code);
    }
    catch {
        // It is gone.
    }
    const map = { version: 3, sources: [path], names: [], mappings: "" };
    return `${MAP_COMMENT}${Buffer.from(JSON.stringify(map)).toString("base64")}\n`;
}
/** Whether a file's map is for Supercov to hold, or to give to Node. */
const holdsMapOf = (name) => maps.stack !== undefined && !maps.others && !inPackage(name);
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
    // One that a hook of the program's resolved comes here alone.
    if (url.startsWith("node:"))
        askBuiltin(url);
    else
        countLoad();
    const isRequired = context.conditions?.includes("require");
    if (!isRequired && url === RUNTIME)
        return { format: "module", shortCircuit: true, source: runtimeExports() };
    const outer = loading;
    loading = true;
    let result;
    try {
        if (!isRequired && context.format == null && readsAsNode() && url.startsWith("file:") && !inPackage(url))
            return loadUntyped(url, context, nextLoad);
        // An attribute no ES module can have is Node's to refuse.
        if (!isRequired && context.format === "module" && !NODE_COVERAGE_FILTERS && readsAsNode() && url.startsWith("file:") && holdsMapOf(url) && Object.keys(context.importAttributes ?? {}).length === 0) {
            const file = readCode(fileURLToPath(url));
            if (file !== undefined) {
                noteLoaded(url);
                return { format: "module", shortCircuit: true, source: withoutMap(url, undefined, file) };
            }
        }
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
    __proto__: null,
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
    inCopy,
    resolvingInCopy,
    splitMap,
};
