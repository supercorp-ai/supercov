"use strict";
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
const { files, isRewritten, measuredFiles } = require("./processStart.cjs");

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
        if (calledByPrinter(supercovReadFileSync) && isRewritten(local)) {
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
