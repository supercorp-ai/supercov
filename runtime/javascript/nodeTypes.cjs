"use strict";
// On Node 22 every isolated TypeScript test process has to start the
// TypeScript compiler. Let the test runner do this once. Only the translation
// is shared. Each worker still loads, instruments and executes its own files.
const { createHash } = require("node:crypto");
const { mkdirSync, readFileSync, realpathSync, statSync, writeFileSync } = require("node:fs");
const Module = require("node:module");
const { resolve, sep } = require("node:path");
const { pathToFileURL } = require("node:url");

const directory = process.env.SUPERCOV_COMPILE_CACHE;
const mode = process.features.typescript;
const digest = data => createHash("sha256").update(data).digest("hex");
const key = "SUPERCOV_NODE_TYPES";

function eligible() {
    // Later Node versions already reuse translations on warm runs. Leave
    // other loaders, native coverage, and explicit cache settings alone.
    if (!directory || process.platform === "win32" || !process.versions.node.startsWith("22.") ||
        !Module.registerHooks || !process.sourceMapsEnabled || (mode !== "strip" && mode !== "transform") ||
        process.permission || process.env.NODE_V8_COVERAGE || process.env.NODE_COMPILE_CACHE !== undefined ||
        process.env.NODE_DISABLE_COMPILE_CACHE || process.env.SUPERCOV_CONTAINER)
        return false;
    const options = (process.env.NODE_OPTIONS ?? "").split(/\s+/);
    const flags = [...process.execArgv, ...options];
    return !flags.some(flag => /^(?:--(?:experimental-)?loader|--experimental-test-coverage|-r|--watch)/.test(flag)) &&
        flags.filter(flag => flag.startsWith("--require")).length === 1 &&
        flags.filter(flag => flag.startsWith("--import")).length === 1;
}

// Use the frontend's file list as a hint only. Bound speculative work and
// leave unsupported syntax and unreadable files to Node at their actual load.
function prepare() {
    const root = resolve(__dirname, "../..");
    const { artifacts } = JSON.parse(readFileSync(resolve(__dirname, "../frontend-cache.json"), "utf8"));
    const files = artifacts.map(entry => entry.path).filter(file =>
        /\.[m]?ts$/.test(file) && !/\.d\.m?ts$/.test(file) &&
        !/(^|\/)(?:node_modules|\.supercov|\.\.)(\/|$)/.test(file));
    if (files.length < 3 || files.length > 256)
        return;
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
            const source = readFileSync(path, "utf8");
            const js = Module.stripTypeScriptTypes(source, { mode, sourceUrl: url, sourceMap: mode === "transform" });
            translations.push([url, [source, js]]);
        }
        catch {
            // The test may never load this file.
        }
    }
    if (!translations.length)
        return;
    const data = JSON.stringify([process.version, mode, translations]);
    const hash = digest(data);
    mkdirSync(directory, { recursive: true });
    writeFileSync(resolve(directory, "types-" + hash), data, { flag: "wx", mode: 0o600 });
    return key + "=" + hash;
}

let prepared;
exports.forWorker = function (options) {
    if (!options?.args?.at(-1)?.match(/\.m?ts$/) ||
        !options.envPairs?.some(pair => pair.startsWith("NODE_TEST_CONTEXT=")))
        return;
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
        const data = readFileSync(resolve(directory, "types-" + hash));
        if (digest(data) !== hash)
            return;
        const [version, compiledMode, entries] = JSON.parse(data);
        if (version !== process.version || compiledMode !== mode)
            return;
        const translations = new Map(entries);
        return (url, input) => {
            const pair = translations.get(url);
            if (!pair || input.source == null || !process.sourceMapsEnabled ||
                Buffer.from(input.source).toString("utf8") !== pair[0])
                return input;
            if (process.env.SUPERCOV_PHASE_TIMING === "1")
                console.error("[supercov] shared TypeScript", url);
            return { ...input, format: "module", source: pair[1] };
        };
    }
    catch {
        // Fall through to Node's native translator.
    }
};
