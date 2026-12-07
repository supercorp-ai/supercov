"use strict";
// V8's coverage files read through the instrumented copies they cover. A
// preload of its own (`--require`): Node's test runner loads no `--import`
// preload in its own process, which reads its test files' coverage, and the
// files have to be read through the copies before it does.
const childProcess = require("node:child_process");
const { readdirSync, readFileSync, renameSync, writeFileSync } = require("node:fs");
const { dirname, resolve } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const PATCHED = Symbol.for("supercov.v8CoverageSpawn");
// V8's coverage of an instrumented copy, as V8 would have given it of the
// author's file. Coverage tools that read V8's own ranges (c8, Node's test
// coverage, a command that keeps NODE_V8_COVERAGE's files) found Supercov's
// probes there: a probe's `||`, a decision's `1 && end(…)` and the block a
// probe opened around the author's statement read as branches of the
// author's, or cut one of the author's in two. The copy's map says where the
// author's text runs in it (`x_supercovAuthored`: the copy's offset, the
// length and the source's offset of each run) and where its own text stands
// in place of the author's (`x_supercovReplaced`: the copy's offset and
// length, the source's offset and length), so each range is placed in the
// author's text exactly: from the author's first character in it to after
// the last, where a text in place of the author's counts as all of what it
// replaced. A range with none of the author's text is left out, and so is a
// function that is all Supercov's, but for what runs after a loop Supercov
// wrapped in a `try`: V8 ends it at the `try`'s block, where without Supercov
// it runs on to the end of the author's body around the loop
// (`x_supercovContinued`: where the loop ends, and where that range ends).
//
// A script is then written as the author's file, as V8 writes it without
// Supercov: its URL the author's file and no source map, which is how c8 and
// v8-to-istanbul read the author's offsets. Node's own test coverage filters
// a script by its URL against the working directory, where the copy is, so
// for it the script keeps the copy's URL and its cached map becomes one that
// places each position at itself in the author's text.
const COPY_MAP = "\n//# sourceMappingURL=data:application/json;base64,";
// Each copy's layout, read once: the source's text, where the source is, and
// for each unit of the copy where a range of the author's starting at it
// starts in the source and where one ending at it ends, or -1 where it is
// Supercov's.
const layoutCache = new Map();
function layoutOf(path) {
    if (layoutCache.has(path))
        return layoutCache.get(path);
    let found;
    try {
        const code = readFileSync(path, "utf8");
        const at = code.lastIndexOf(COPY_MAP);
        if (at >= 0 && code.includes("__supercov")) {
            const encoded = /^[A-Za-z0-9+/=]*/.exec(code.slice(at + COPY_MAP.length))[0];
            const map = JSON.parse(Buffer.from(encoded, "base64").toString("utf8"));
            const source = map?.sourcesContent?.[0];
            const runs = map?.x_supercovAuthored;
            const replaced = map?.x_supercovReplaced ?? [];
            if (typeof source === "string" && Array.isArray(runs) && Array.isArray(replaced) && typeof map.sources?.[0] === "string") {
                const startOf = new Int32Array(code.length).fill(-1);
                const endOf = new Int32Array(code.length).fill(-1);
                let consistent = true;
                for (let index = 0; index + 2 < runs.length && consistent; index += 3) {
                    const [copy, length, from] = [runs[index], runs[index + 1], runs[index + 2]];
                    // A copy that another tool changed after Supercov wrote it
                    // is no longer laid out as its map says.
                    consistent = code.startsWith(source.slice(from, from + length), copy) && copy + length <= at;
                    for (let unit = 0; unit < length && consistent; unit++) {
                        startOf[copy + unit] = from + unit;
                        endOf[copy + unit] = from + unit + 1;
                    }
                }
                for (let index = 0; index + 3 < replaced.length && consistent; index += 4) {
                    const [copy, length, from, replacedLength] = replaced.slice(index, index + 4);
                    consistent = copy + length <= at && from + replacedLength <= source.length;
                    for (let unit = 0; unit < length && consistent; unit++) {
                        startOf[copy + unit] = from;
                        endOf[copy + unit] = from + replacedLength;
                    }
                }
                const pairs = Array.isArray(map.x_supercovContinued) ? map.x_supercovContinued : [];
                const continued = new Map();
                for (let index = 0; index + 1 < pairs.length; index += 2)
                    continued.set(pairs[index], pairs[index + 1]);
                if (consistent)
                    found = { source, startOf, endOf, continued, file: resolve(dirname(path), map.sourceRoot ?? "", map.sources[0]) };
            }
        }
    }
    catch {
        found = undefined;
    }
    layoutCache.set(path, found);
    return found;
}
// Whether a range ends where Supercov's probe (`S[n] === C.e || hit(n)`)
// cut it: V8 ends a range that has no end of its own (what runs after a
// statement that may jump) at the next range beside it, and in the copy that
// is a probe's `||`. Nothing of the author's ends inside a probe.
function cutByProbe(code, startOf, start, end) {
    let last = end;
    while (last > start && startOf[last - 1] < 0)
        last -= 1;
    return code.startsWith("||", end) || code.slice(last, end).includes("||");
}
// One function's ranges in the author's offsets: V8 lists them parent before
// child, in order.
function rangesThroughCopy(ranges, layout, code, whole) {
    const { source, startOf, endOf, continued } = layout;
    const has = (start, end) => {
        for (let unit = start; unit < end; unit++)
            if (startOf[unit] >= 0)
                return true;
        return false;
    };
    // Where what runs after a wrapped loop ends without Supercov, for a
    // range of Supercov's text that starts right after the loop.
    const after = (range) => {
        const before = range.startOffset - 1;
        return before >= 0 && startOf[before] >= 0 ? continued.get(endOf[before]) : undefined;
    };
    const kept = ranges.map((range, index) => (whole && index === 0) || has(range.startOffset, range.endOffset) ||
        (index > 0 && after(range) !== undefined));
    if (!kept[0])
        return undefined;
    const parents = [];
    const stack = [];
    ranges.forEach((range, index) => {
        while (stack.length && ranges[stack.at(-1)].endOffset < range.endOffset)
            stack.pop();
        parents.push(stack.at(-1));
        stack.push(index);
    });
    const placed = [];
    ranges.forEach((range, index) => {
        if (!kept[index])
            return;
        if (whole && index === 0) {
            placed.push({ range: { ...range, startOffset: 0, endOffset: source.length }, parent: undefined, copy: [0, code.length] });
            return;
        }
        const parent = parents[index];
        if (!has(range.startOffset, range.endOffset)) {
            placed.push({
                range: { ...range, startOffset: endOf[range.startOffset - 1], endOffset: after(range) },
                parent,
                copy: [range.startOffset, range.endOffset],
            });
            return;
        }
        let end = range.endOffset;
        if (index > 0 && parent !== undefined && cutByProbe(code, startOf, range.startOffset, end)) {
            // As far as V8 would have taken it without Supercov's ranges:
            // the next of the author's beside it, or its parent's end.
            end = ranges[parent].endOffset;
            for (let next = index + 1; next < ranges.length; next++) {
                if (kept[next] && ranges[next].startOffset >= range.endOffset && ranges[next].startOffset < end) {
                    end = ranges[next].startOffset;
                    break;
                }
            }
        }
        let start = range.startOffset;
        while (start < end && startOf[start] < 0)
            start += 1;
        while (end > start && startOf[end - 1] < 0)
            end -= 1;
        placed.push({
            range: { ...range, startOffset: startOf[start], endOffset: endOf[end - 1] },
            parent,
            copy: [start, end],
        });
    });
    // V8 joins a range to the one before it beside it when both ran as often
    // and nothing lies between them: here, nothing of the author's.
    const joined = [];
    for (const entry of placed) {
        const before = joined.at(-1);
        if (before && entry.parent !== undefined && before.parent === entry.parent && before.range.count === entry.range.count &&
            before.copy[1] <= entry.copy[0] && !has(before.copy[1], entry.copy[0])) {
            before.range = { ...before.range, endOffset: Math.max(before.range.endOffset, entry.range.endOffset) };
            before.copy = [before.copy[0], Math.max(before.copy[1], entry.copy[1])];
            continue;
        }
        joined.push(entry);
    }
    return joined.map((entry) => entry.range);
}
// A source map of the author's text onto itself, with a mapping at each
// position a range starts or ends at, as Node's test coverage looks them up.
const VLQ_DIGITS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
function vlq(value) {
    let rest = value < 0 ? (-value << 1) | 1 : value << 1;
    let text = "";
    do {
        let digit = rest & 31;
        rest >>>= 5;
        if (rest)
            digit |= 32;
        text += VLQ_DIGITS[digit];
    } while (rest);
    return text;
}
function selfMap(source, sources, functions) {
    const starts = [0];
    for (let at = source.indexOf("\n"); at >= 0; at = source.indexOf("\n", at + 1))
        starts.push(at + 1);
    const lineOf = (offset) => {
        let low = 0;
        let high = starts.length - 1;
        while (low < high) {
            const middle = (low + high + 1) >> 1;
            if (starts[middle] <= offset)
                low = middle;
            else
                high = middle - 1;
        }
        return low;
    };
    // For each line, the columns mapped and where each maps to.
    const columns = starts.map((_, line) => new Map([[0, [line, 0]]]));
    const place = (offset) => {
        const line = lineOf(offset);
        columns[line].set(offset - starts[line], [line, offset - starts[line]]);
    };
    for (const fn of functions)
        for (const range of fn.ranges) {
            place(range.startOffset);
            place(Math.max(range.startOffset, range.endOffset - 1));
            // Node finds a range's first line by a search that may take the
            // line before one it starts at the beginning of, and then looks
            // one past that line's end: there, the next line's start.
            const line = lineOf(range.startOffset);
            if (line > 0 && starts[line] === range.startOffset)
                columns[line - 1].set(starts[line] - starts[line - 1], [line, 0]);
        }
    let previous = [0, 0];
    const mappings = columns.map((placed) => {
        let column = 0;
        return [...placed.entries()].sort(([a], [b]) => a - b).map(([at, [line, to]]) => {
            const segment = vlq(at - column) + vlq(0) + vlq(line - previous[0]) + vlq(to - previous[1]);
            column = at;
            previous = [line, to];
            return segment;
        }).join(",");
    }).join(";");
    return { version: 3, sources, sourcesContent: [source], names: [], mappings, x_supercovSelf: true };
}
// One script of a coverage file read through its copy, in the form `forNode`
// asks: Node's test coverage's (the copy's URL, a map onto the author's text)
// or every other reader's (the author's file). A script already read through
// its copy by Node's form is moved to the other.
function throughCopy(script, cache, forNode) {
    let path;
    try {
        path = script.url.startsWith("file:") ? fileURLToPath(script.url) : undefined;
    }
    catch {
        path = undefined;
    }
    const layout = path && layoutOf(path);
    if (!layout)
        return undefined;
    const cached = cache?.[script.url];
    let functions = script.functions;
    if (!cached?.data?.x_supercovSelf) {
        const code = readFileSync(path, "utf8");
        functions = [];
        script.functions.forEach((fn, index) => {
            // The whole script's own range covers the author's whole file.
            const whole = index === 0 && fn.ranges[0]?.startOffset === 0;
            const ranges = rangesThroughCopy(fn.ranges, layout, code, whole);
            if (ranges)
                functions.push({ ...fn, ranges });
        });
    }
    else if (forNode)
        return undefined;
    if (forNode)
        return {
            script: { ...script, functions },
            cached: {
                lineLengths: layout.source.split("\n").map((line) => line.length),
                data: selfMap(layout.source, cached?.data?.sources ?? [pathToFileURL(layout.file).href], functions),
            },
        };
    return { script: { ...script, url: pathToFileURL(layout.file).href, functions }, cached: undefined };
}
// Every file V8 wrote into `directory`, read through the copies they cover;
// written again only where something changed. `forNode`: the directory is
// Node's test coverage's own, which it reads itself.
function rewriteV8Coverage(directory, forNode = false) {
    let names;
    try {
        names = readdirSync(directory).filter((name) => /^coverage-.*\.json$/.test(name));
    }
    catch {
        return;
    }
    for (const name of names) {
        const path = resolve(directory, name);
        try {
            const report = JSON.parse(readFileSync(path, "utf8"));
            if (!Array.isArray(report?.result))
                continue;
            const cache = { ...report["source-map-cache"] };
            let changed = false;
            const result = report.result.map((script) => {
                const read = throughCopy(script, cache, forNode);
                if (!read)
                    return script;
                changed = true;
                if (read.cached)
                    cache[script.url] = read.cached;
                else
                    delete cache[script.url];
                return read.script;
            });
            if (!changed)
                continue;
            const rewritten = { ...report, result };
            if (report["source-map-cache"] || Object.keys(cache).length)
                rewritten["source-map-cache"] = cache;
            const temporary = `${path}.${process.pid}.supercov`;
            writeFileSync(temporary, JSON.stringify(rewritten));
            renameSync(temporary, path);
        }
        catch { }
    }
}
// Whether this process runs Node's own test coverage, which sets
// NODE_V8_COVERAGE to a directory of its own and reads it itself.
const NODE_TEST_COVERAGE = [...process.execArgv, ...(process.env.NODE_OPTIONS ?? "").split(/\s+/)]
    .includes("--experimental-test-coverage");
// Every child starts through `ChildProcess.prototype.spawn`, Node's test
// runner's too, whose `spawn` was taken before `child_process` was patched
// here. A child that writes V8's coverage has its files read through the
// copies when it exits, before its parent reads them (c8 when its child
// exits, Node's test runner after its last test): this listener is the first.
function patchChildSpawn() {
    // Loaded twice in a process (a preload and launchSupervisor.mjs), it
    // patches once.
    if (globalThis[PATCHED])
        return;
    globalThis[PATCHED] = true;
    const prototype = childProcess.ChildProcess.prototype;
    const original = prototype.spawn;
    prototype.spawn = function supercovSpawn(options) {
        const launched = Reflect.apply(original, this, arguments);
        const pair = Array.isArray(options?.envPairs)
            ? options.envPairs.findLast((entry) => typeof entry === "string" && entry.startsWith("NODE_V8_COVERAGE="))?.slice("NODE_V8_COVERAGE=".length)
            : process.env.NODE_V8_COVERAGE;
        if (pair) {
            const directory = resolve(typeof options?.cwd === "string" ? options.cwd : process.cwd(), pair);
            const forNode = NODE_TEST_COVERAGE && directory === resolve(process.env.NODE_V8_COVERAGE ?? "");
            this.once("exit", () => rewriteV8Coverage(directory, forNode));
        }
        return launched;
    };
}
patchChildSpawn();
module.exports = { rewriteV8Coverage };
