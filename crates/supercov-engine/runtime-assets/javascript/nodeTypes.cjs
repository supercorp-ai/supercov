"use strict";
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
    const { artifacts } = JSON.parse(readFileSync(resolve(__dirname, "../frontend-cache.json"), "utf8"));
    const files = artifacts.map(entry => entry.path).filter(file =>
        /\.m?ts$/.test(file) && !/\.d\.m?ts$/.test(file) &&
        !/(^|\/)(?:node_modules|\.supercov|\.\.)(\/|$)/.test(file));
    if (files.length < 3 || files.length > 256)
        return;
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
            // A missing manifest or unavailable scratch directory is a miss.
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
