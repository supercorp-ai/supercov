"use strict";
// Where an `import` leads in a measured process, and what a `require` that
// found nothing was looking for. register.mjs registers these hooks in the
// thread that loads modules where Node can, and in one of their own where it
// cannot (resolve-loader.mjs).
const { registerHooks } = require("node:module");
const { dirname, resolve: resolvePath, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { askBuiltin, files, part } = require("./processStart.cjs");
const { appendFileSync, existsSync, readFileSync, realpathSync, renameSync, writeFileSync } = files;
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
const GENERATED_TARGET = "__SUPERCOV_PLAYWRIGHT_MODULE__";
const TARGET = process.env.SUPERCOV_PLAYWRIGHT_MODULE ??
    (GENERATED_TARGET.startsWith("__") ? "@playwright/test" : GENERATED_TARGET);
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
// A strong pass starts a worker process for every copy of a test file, and
// until a copy takes its assignment each does the same: it loads Vitest, some
// 270 modules, and a fifth of its start was Node finding their files again.
// The first worker writes where each was found (`path`), and the others read
// it. Only a dependency's import of a dependency or a built-in is written,
// and only up to the copy's assignment (`resolvedStart`): from there on Node
// answers, as a test may change what a specifier finds.
let start;
const START_ENDED = Symbol.for("supercov.resolvedStart");
function rememberStart(path) {
    let found;
    try {
        found = JSON.parse(readFileSync(path, "utf8"));
    }
    catch {
        // The first of them: it finds each file itself.
    }
    start = { found, noted: found ? undefined : {} };
    globalThis[START_ENDED] = () => {
        const noted = start?.noted;
        start = undefined;
        delete globalThis[START_ENDED];
        if (!noted || existsSync(path))
            return;
        try {
            writeFileSync(`${path}.${process.pid}`, JSON.stringify(noted));
            renameSync(`${path}.${process.pid}`, path);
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
    const key = start && startKey(context);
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
    const required = context.conditions?.includes("require");
    if (!required && url === RUNTIME)
        return { format: "module", shortCircuit: true, source: runtimeExports() };
    const outer = loading;
    loading = true;
    let result;
    try {
        result = nextLoad(url, context);
    }
    finally {
        loading = outer;
    }
    return required ? result : loaded(url, result);
}
// Supercov's own ES modules import the runtime this process has, which is
// loaded as CommonJS (`part`): a process never has two.
function runtimeExports() {
    const own = `process[Symbol.for(${JSON.stringify(`supercov ${OWN_FILES}`)})]`;
    return `export const { ${Object.keys(part("./runtime.mjs")).join(", ")} } = ${own}.part("./runtime.mjs");\n`;
}
function loaded(url, result) {
    noteLoaded(url);
    if (!NODE_COVERAGE_FILTERS || result.source == null || !url.startsWith("file:"))
        return result;
    const text = typeof result.source === "string" ? result.source : Buffer.from(result.source).toString("utf8");
    const mapped = mapToCopy(text, fileURLToPath(url));
    return mapped === text ? result : { ...result, source: mapped };
}

// Whether this thread can have the resolve hook, and nothing here needs a
// `load` hook it cannot have. The hooks are in a thread of their own if not.
const RESOLVE_HOOK = typeof registerHooks === "function" && (LOAD_HOOK || !NODE_COVERAGE_FILTERS);

module.exports = {
    LOAD_HOOK,
    NODE_COVERAGE_FILTERS,
    RESOLVE_HOOK,
    countLoad,
    initialize,
    isLoading,
    load,
    loadSync,
    mapToCopy,
    rememberStart,
    resolve,
    resolveSync,
    resolvingInCopy,
};
