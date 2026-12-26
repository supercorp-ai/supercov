"use strict";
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
