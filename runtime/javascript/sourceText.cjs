"use strict";
// A test can read a measured file as text instead of importing it: to check
// what it says, or to run it in a `vm` sandbox of its own, as a browser
// script's test does without a browser. The instrumented copy then changed
// the test's result: a test that parsed the script's first line failed on
// the runtime loader there, and a script run in a fresh context failed on
// "Cannot read properties of undefined (reading 'mcdcBegin')". A test file
// (`*.test.*`, `*.spec.*`, or one under test/, tests/, __tests__/, spec/ or
// e2e/) reads a measured file as its author wrote it, and so does TypeScript
// for a test that calls it. Everything else reads the copy: a server of the
// project's own, a bundler, a helper, so a browser is served what Supercov
// measures. Supercov's own browser fixtures serve
// public/app.js from a server.mjs that reads it with fs. Code run in a `vm`
// context that is a measured file, as written or as the copy, runs as the
// copy with the process's runtime there, so a sandboxed script is measured.
const { isAbsolute, resolve, sep } = require("node:path");
const { fileURLToPath } = require("node:url");
const { builtin, callSites, files, isRewritten, isURL, measuredFiles, part, pathOf, relativePath } = require("./processStart.cjs");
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
/** The path a file has in the copy, by `/`: undefined for one outside it. */
const local = (file) => {
    // Absolute and with nothing to resolve: inside a root it starts with it.
    if (prefixes && typeof file === "string" && file[0] === "/" && !/\/\.{0,2}(?:\/|$)/.test(file)) {
        for (const prefix of prefixes)
            if (file.startsWith(prefix))
                return file.slice(prefix.length);
    }
    let absolute;
    try {
        absolute = resolve(isURL(file) ? fileURLToPath(file) : file);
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
// Whose code a frame ran, by its file as it ran: Node's module `loader`'s, an
// installed `package`'s or the `project`'s; undefined for the rest of Node's and
// for Supercov's, which sit in between. The loader reads what a `require` names,
// to run it: the copy, a few frames below the test that requires it. A package's
// own code is no test, wherever a map says it was written. A directory a tool
// keeps in node_modules (`.cache`, `.vite-temp`) can hold a compiled test.
const ranBy = (site) => {
    if (site.isEval())
        return "project";
    const file = site.getFileName();
    if (typeof file !== "string")
        return undefined;
    if (file.startsWith("node:"))
        return file.startsWith("node:internal/modules/") ? "loader" : undefined;
    const segments = file.split(/[\\/]/);
    const packages = segments.lastIndexOf("node_modules");
    const own = segments.lastIndexOf(".supercov");
    // Supercov's runtime is a package of the copy's `.supercov`.
    if (own >= 0 && packages === own + 1)
        return undefined;
    return packages > own && !(segments[packages + 1] ?? ".").startsWith(".") ? "package" : "project";
};
// TypeScript reads for whoever calls it. A test that compiled the project's
// sources saw none of their type errors, as the copy says `@ts-nocheck`, and got
// declarations of the probes. ts-node, ts-jest and a build's script run the code
// they ask it for: the copy's.
const COMPILER = /[\\/]lib[\\/]typescript\.js$/;
const readForTest = (compiler, above, sites) => {
    const others = (site) => site.getFileName() !== compiler && ranBy(site) !== undefined;
    // Files that import each other are read hundreds of frames below the call.
    const caller = sites.find(others) ?? callSites(above, Infinity)?.find(others);
    const file = caller && ranBy(caller) === "project" ? pathOf(caller.getFileName()) : undefined;
    return file !== undefined && testFile(local(file) ?? "");
};
// Whether the first project frame above `above` is a test file's.
const readByTest = (above) => {
    // First by the frames as they ran: a process with source-map-support maps
    // each frame of a stack it formats, which was most of what reading a file
    // cost under Jest.
    const sites = callSites(above, 8) ?? [];
    const reader = sites.find(ranBy);
    if (reader !== undefined && ranBy(reader) !== "project") {
        const file = reader.getFileName();
        return COMPILER.test(file) && readForTest(file, above, sites);
    }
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
    return inside !== undefined && isRewritten(inside) ? authoredText(inside) : file;
}
// The measured file that what runs now makes a text of, by its path in the copy.
let asText;
/** Runs `make`, in which everything reads `file` as its author wrote it. */
function readAsWritten(file, make) {
    asText ??= new (builtin("async_hooks").AsyncLocalStorage)();
    return asText.run(local(file), make);
}
/** The file to read for `target`, which `above` was called with. */
function asAuthored(target, above) {
    const inside = local(target);
    if (inside !== undefined && inside === asText?.getStore())
        return authoredFile(target);
    return inside !== undefined && authored.has(inside) && readByTest(above) && isRewritten(inside)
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

module.exports = { asAuthored, authoredFile, copyOf, inCopy: local, readAsWritten, workspace };
