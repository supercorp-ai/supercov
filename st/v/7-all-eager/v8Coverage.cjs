"use strict";
// V8's coverage files read through the instrumented copies they cover,
// loaded only where a process wrote some (v8CoverageHook.cjs,
// launchSupervisor.cjs, and the run once its command is done).
const { readdirSync, readFileSync, renameSync, writeFileSync } = require("node:fs");
const { dirname, join, relative, resolve } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
// V8's coverage of an instrumented copy, as V8 would have given it of the
// author's file. Coverage tools that read V8's own ranges (c8, Node's test
// coverage, a command that keeps NODE_V8_COVERAGE's files) found Supercov's
// probes there: a probe's `||`, a decision's `1 && end(...)` and the block a
// probe opened around the author's statement read as branches of the
// author's, or cut one of the author's in two. The copy's map says where the
// author's text runs in it (`x_supercovAuthored`: the copy's offset, the
// length and the source's offset of each run) and where its own text stands
// in place of the author's (`x_supercovReplaced`: the copy's offset and
// length, the source's offset and length), so each range is placed in the
// author's text exactly: from the author's first character in it to after
// the last, where a text in place of the author's counts as all of what it
// replaced. The layout is kept beside the workspace's runtime
// (`.supercov/node_modules/.layout/<file>.json`), not in the copy's map,
// which every tool that loads the copy parses. A range with none of the author's text is left out, and so is a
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
// The layout the frontend kept for the copy at `path`, under the nearest
// directory above it whose runtime has one for it: the workspace's, where a
// package of the project has a runtime of its own too.
function keptLayout(path) {
    for (let directory = dirname(path);; directory = dirname(directory)) {
        try {
            return JSON.parse(readFileSync(join(directory, ".supercov/node_modules/.layout", `${relative(directory, path)}.json`), "utf8"));
        }
        catch { }
        if (dirname(directory) === directory)
            return undefined;
    }
}
function layoutOf(path) {
    if (layoutCache.has(path))
        return layoutCache.get(path);
    let found;
    try {
        found = layoutOfCode(path, readFileSync(path, "utf8"));
    }
    catch {
        found = undefined;
    }
    layoutCache.set(path, found);
    return found;
}
// The layout of a copy whose text is `code`: its map ends the text, and the
// layout the frontend kept for it is laid out as the text is.
function layoutOfCode(path, code) {
    const at = code.lastIndexOf(COPY_MAP);
    if (at < 0 || !code.includes("__supercov"))
        return undefined;
    const encoded = /^[A-Za-z0-9+/=]*/.exec(code.slice(at + COPY_MAP.length))[0];
    const map = JSON.parse(Buffer.from(encoded, "base64").toString("utf8"));
    const source = map?.sourcesContent?.[0];
    const layout = keptLayout(path);
    const runs = layout?.x_supercovAuthored;
    const replaced = layout?.x_supercovReplaced ?? [];
    if (typeof source !== "string" || !Array.isArray(runs) || !Array.isArray(replaced) || typeof map.sources?.[0] !== "string")
        return undefined;
    const startOf = new Int32Array(code.length).fill(-1);
    const endOf = new Int32Array(code.length).fill(-1);
    for (let index = 0; index + 2 < runs.length; index += 3) {
        const [copy, length, from] = [runs[index], runs[index + 1], runs[index + 2]];
        // A copy that another tool changed after Supercov wrote it is no
        // longer laid out as its map says.
        if (!code.startsWith(source.slice(from, from + length), copy) || copy + length > at)
            return undefined;
        for (let unit = 0; unit < length; unit++) {
            startOf[copy + unit] = from + unit;
            endOf[copy + unit] = from + unit + 1;
        }
    }
    for (let index = 0; index + 3 < replaced.length; index += 4) {
        const [copy, length, from, replacedLength] = replaced.slice(index, index + 4);
        if (copy + length > at || from + replacedLength > source.length)
            return undefined;
        for (let unit = 0; unit < length; unit++) {
            startOf[copy + unit] = from;
            endOf[copy + unit] = from + replacedLength;
        }
    }
    const pairs = Array.isArray(layout.x_supercovContinued) ? layout.x_supercovContinued : [];
    const continued = new Map();
    for (let index = 0; index + 1 < pairs.length; index += 2)
        continued.set(pairs[index], pairs[index + 1]);
    return { source, startOf, endOf, continued, replaced, at, file: resolve(dirname(path), map.sourceRoot ?? "", map.sources[0]) };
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
// Vitest's v8 provider reads V8's ranges of the module Vite made of the copy
// (`ast-v8-to-istanbul`, over the module's code and its map onto the
// author's file): a probe's range moved the author's counts, and the map,
// exact only where the author's text is, placed a node that starts or ends
// in Supercov's text (an arrow's block, a probe's parentheses) elsewhere than
// the author's node. The module is given back as Vite would have made it of
// the author's file: Supercov's text left out and the author's put back where
// Supercov's stood in place of it, the rest (what Vite wrote) kept, a map as
// Vite's (a mapping at each word's start and every other character, onto the
// author's text, and Vite's own where it wrote text), and V8's ranges in that
// module as they are read of a copy's (`rangesThroughCopy`). Which characters
// of the module are the copy's is found by comparing the two texts token by
// token. Anything it cannot place is left as Vitest read it.
const TOKEN = /\w+|\s+|[^\w\s]/g;
const WORD = /\w/;
// Pairs of equal tokens of `a` and `b` in order, as many as there can be
// (Myers' difference), or none when they differ in more than `limit` tokens.
function commonTokens(a, b, limit = 4096) {
    let start = 0;
    while (start < a.length && start < b.length && a[start] === b[start])
        start += 1;
    let endA = a.length;
    let endB = b.length;
    while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
        endA -= 1;
        endB -= 1;
    }
    const n = endA - start;
    const m = endB - start;
    const pairs = [];
    for (let index = 0; index < start; index++)
        pairs.push([index, index]);
    const trace = [];
    let v = new Int32Array(3);
    let last = -1;
    for (let d = 0; d <= n + m && last < 0; d++) {
        if (d > limit)
            return undefined;
        const previous = v;
        trace.push(previous);
        v = new Int32Array(2 * d + 3);
        const at = (array, depth, k) => array[k + depth + 1];
        for (let k = -d; k <= d; k += 2) {
            let x = d === 0 ? 0 : k === -d || (k !== d && at(previous, d - 1, k - 1) < at(previous, d - 1, k + 1)) ? at(previous, d - 1, k + 1) : at(previous, d - 1, k - 1) + 1;
            let y = x - k;
            while (x < n && y < m && a[start + x] === b[start + y]) {
                x += 1;
                y += 1;
            }
            v[k + d + 1] = x;
            if (x >= n && y >= m) {
                last = d;
                break;
            }
        }
        trace[d] = v;
    }
    if (last < 0)
        return undefined;
    const middle = [];
    let x = n;
    let y = m;
    for (let d = last; d > 0; d--) {
        const previous = trace[d - 1];
        const at = (k) => previous[k + d];
        const k = x - y;
        const back = k === -d || (k !== d && at(k - 1) < at(k + 1)) ? k + 1 : k - 1;
        const backX = at(back);
        const backY = backX - back;
        while (x > backX && y > backY && x > (back === k + 1 ? backX : backX + 1)) {
            x -= 1;
            y -= 1;
            middle.push([start + x, start + y]);
        }
        x = backX;
        y = backY;
    }
    while (x > 0 && y > 0) {
        x -= 1;
        y -= 1;
        middle.push([start + x, start + y]);
    }
    pairs.push(...middle.reverse());
    for (let index = 0; endA + index < a.length; index++)
        pairs.push([endA + index, endB + index]);
    return pairs;
}
function decodedMappings(mappings) {
    const digits = new Map([...VLQ_DIGITS].map((character, value) => [character, value]));
    const state = [0, 0, 0, 0, 0];
    return mappings.split(";").map((line) => {
        state[0] = 0;
        return (line ? line.split(",") : []).map((segment) => {
            const fields = [];
            let value = 0;
            let shift = 0;
            for (const character of segment) {
                const digit = digits.get(character);
                value += (digit & 31) << shift;
                if (digit & 32) {
                    shift += 5;
                    continue;
                }
                fields.push(value & 1 ? -(value >>> 1) : value >>> 1);
                value = 0;
                shift = 0;
            }
            return fields.map((delta, index) => (state[index] += delta));
        });
    });
}
function encodedMappings(lines) {
    const state = [0, 0, 0, 0, 0];
    return lines.map((segments) => {
        state[0] = 0;
        return segments.map((segment) => segment.map((value, index) => {
            const delta = value - state[index];
            state[index] = value;
            return vlq(delta);
        }).join("")).join(",");
    }).join(";");
}
function vitestV8ThroughCopy(result, functions, wrapperLength, layout, copyText) {
    const { code, map } = result ?? {};
    if (typeof code !== "string" || typeof map?.mappings !== "string" || !Array.isArray(map.sources))
        return undefined;
    const { source, startOf, replaced, continued } = layout;
    // Vite's map comment ends the module, not the copy's.
    const tail = /\n\/\/# sourceMapping(?:Source|URL)=[^\n]*(?:\n\/\/# sourceMapping(?:Source|URL)=[^\n]*)*\s*$/.exec(code);
    const copyTokens = copyText.slice(0, layout.at).match(TOKEN) ?? [];
    const codeTokens = code.slice(0, tail ? tail.index : code.length).match(TOKEN) ?? [];
    const pairs = commonTokens(copyTokens, codeTokens);
    if (!pairs)
        return undefined;
    const offsets = (tokens) => {
        const starts = new Int32Array(tokens.length);
        let at = 0;
        tokens.forEach((token, index) => {
            starts[index] = at;
            at += token.length;
        });
        return starts;
    };
    const copyStarts = offsets(copyTokens);
    const codeStarts = offsets(codeTokens);
    const fromCopy = new Int32Array(code.length).fill(-1);
    for (const [inCopy, inCode] of pairs)
        for (let unit = 0; unit < copyTokens[inCopy].length; unit++)
            fromCopy[codeStarts[inCode] + unit] = copyStarts[inCopy] + unit;
    // Each run of Supercov's text in place of the author's, by its first unit.
    const replacing = new Map();
    const inReplaced = new Uint8Array(layout.at);
    for (let index = 0; index + 3 < replaced.length; index += 4) {
        const [copy, length, from, replacedLength] = replaced.slice(index, index + 4);
        replacing.set(copy, [length, from, replacedLength]);
        inReplaced.fill(1, copy, copy + length);
    }
    // The module without Supercov: its text, and for each unit the author's
    // offset or the module's unit Vite wrote it as; for each unit of the
    // module, where a range starting at it starts and one ending after it ends.
    const text = [];
    const authorOf = [];
    const writtenAs = [];
    const startIn = new Int32Array(code.length).fill(-1);
    const endIn = new Int32Array(code.length).fill(-1);
    const placedAuthor = new Int32Array(source.length + 1).fill(-1);
    for (let unit = 0; unit < code.length; unit++) {
        const copy = fromCopy[unit];
        const here = text.length;
        if (copy >= 0 && inReplaced[copy]) {
            const run = replacing.get(copy);
            if (!run)
                return undefined;
            const [length, from, replacedLength] = run;
            for (let offset = 0; offset < length; offset++)
                if (fromCopy[unit + offset] !== copy + offset)
                    return undefined;
            for (let offset = 0; offset < replacedLength; offset++) {
                text.push(source[from + offset]);
                authorOf.push(from + offset);
                writtenAs.push(-1);
                placedAuthor[from + offset] = here + offset;
            }
            startIn.fill(here, unit, unit + length);
            endIn.fill(here + replacedLength, unit, unit + length);
            unit += length - 1;
            continue;
        }
        if (copy >= 0 && startOf[copy] < 0)
            continue;
        text.push(code[unit]);
        authorOf.push(copy >= 0 ? startOf[copy] : -1);
        writtenAs.push(copy >= 0 ? -1 : unit);
        if (copy >= 0)
            placedAuthor[startOf[copy]] = here;
        startIn[unit] = here;
        endIn[unit] = here + 1;
    }
    const plain = text.join("");
    // V8's ranges count from the start of the script Vitest ran: its wrapper,
    // the module, and what follows it.
    let length = wrapperLength + code.length;
    for (const fn of functions)
        for (const range of fn.ranges)
            length = Math.max(length, range.endOffset);
    const shift = plain.length - code.length;
    const scriptStart = new Int32Array(length).fill(-1);
    const scriptEnd = new Int32Array(length).fill(-1);
    for (let unit = 0; unit < length; unit++) {
        const inCode = unit - wrapperLength;
        if (inCode < 0 || inCode >= code.length) {
            const at = inCode < 0 ? unit : unit + shift;
            scriptStart[unit] = at;
            scriptEnd[unit] = at + 1;
        }
        else if (startIn[inCode] >= 0) {
            scriptStart[unit] = wrapperLength + startIn[inCode];
            scriptEnd[unit] = wrapperLength + endIn[inCode];
        }
    }
    const endAfter = (authorEnd) => (authorEnd > 0 && placedAuthor[authorEnd - 1] >= 0 ? wrapperLength + placedAuthor[authorEnd - 1] + 1 : undefined);
    const continuedIn = new Map();
    for (const [loopEnd, rangeEnd] of continued) {
        const [from, to] = [endAfter(loopEnd), endAfter(rangeEnd)];
        if (from !== undefined && to !== undefined)
            continuedIn.set(from, to);
    }
    const script = `${" ".repeat(wrapperLength)}${code}${" ".repeat(Math.max(0, length - wrapperLength - code.length))}`;
    const read = [];
    for (const fn of functions) {
        const ranges = rangesThroughCopy(fn.ranges, { source: "", startOf: scriptStart, endOf: scriptEnd, continued: continuedIn }, script, false);
        if (ranges)
            read.push({ ...fn, ranges });
    }
    // The map, as Vite's of a module it changed only where it wrote text.
    const authorLines = [0];
    for (let at = source.indexOf("\n"); at >= 0; at = source.indexOf("\n", at + 1))
        authorLines.push(at + 1);
    const lineOf = (offset) => {
        let low = 0;
        let high = authorLines.length - 1;
        while (low < high) {
            const middle = (low + high + 1) >> 1;
            if (authorLines[middle] <= offset)
                low = middle;
            else
                high = middle - 1;
        }
        return low;
    };
    const vite = decodedMappings(map.mappings);
    const codeLines = [0];
    for (let at = code.indexOf("\n"); at >= 0; at = code.indexOf("\n", at + 1))
        codeLines.push(at + 1);
    let codeLine = 0;
    const viteAt = (unit) => {
        while (codeLine + 1 < codeLines.length && codeLines[codeLine + 1] <= unit)
            codeLine += 1;
        while (codeLine > 0 && codeLines[codeLine] > unit)
            codeLine -= 1;
        return vite[codeLine]?.find((segment) => segment[0] === unit - codeLines[codeLine]);
    };
    const lines = [[]];
    let column = 0;
    let inWord = false;
    for (let at = 0; at < plain.length; at++) {
        const character = plain[at];
        if (character === "\n") {
            lines.push([]);
            column = 0;
            inWord = false;
            continue;
        }
        const author = authorOf[at];
        if (author >= 0) {
            // Vite starts a chunk where it changed the text before.
            if (at > 0 && authorOf[at - 1] !== author - 1)
                inWord = false;
            if (!WORD.test(character) || !inWord) {
                const line = lineOf(author);
                lines.at(-1).push([column, 0, line, author - authorLines[line]]);
            }
            inWord = WORD.test(character);
        }
        else {
            inWord = false;
            const segment = viteAt(writtenAs[at]);
            if (segment?.length >= 4)
                lines.at(-1).push([column, ...segment.slice(1)]);
        }
        column += 1;
    }
    return {
        result: {
            code: plain,
            map: { ...map, sourcesContent: map.sourcesContent ?? [source], mappings: encodedMappings(lines) },
        },
        functions: read,
    };
}

// Istanbul's coverage of the copy, as Istanbul gives it of the author's file.
// Istanbul instruments what it is given (babel-jest's babel-plugin-istanbul,
// Vitest's istanbul provider), and it counted the copy's nodes: Supercov's probes were
// statements and branches of their own, a probe's wrapper moved where a
// branch's arm starts, and the rest was read through the copy's map, which
// left out what Istanbul keeps of each item without one (its `line`) and
// placed a function's or an arm's end inexactly. So the author's file is
// instrumented too (jestTransform.cjs, vitestReporter.mjs), and the copy's code keeps its counters
// but takes the author's coverage table (`coverageData`, its hash): each
// item of the author's is counted by the copy's item over the same text of
// the author's (`layout`: where the author's text runs in the copy), Istanbul
// visits both in the same order, and every other counter of the copy's
// counts nothing. A copy whose items do not line up with the author's, item
// for item, is left as Istanbul read it.
const COVERAGE_DATA = "var coverageData = ";

// The coverage table in an instrumented file: the counter function's name,
// the table's text and where it starts, and the table.
function coverageTable(code) {
    const header = /function (cov_[A-Za-z0-9]+)\s*\(\)\s*\{\s*var path = "(?:[^"\\]|\\.)*";\s*var hash = "([0-9a-f]+)";/.exec(code);
    if (!header)
        return undefined;
    const start = code.indexOf(COVERAGE_DATA, header.index) + COVERAGE_DATA.length;
    const end = /;\s*var coverage = global\[gcv\]/g;
    end.lastIndex = start;
    const found = start >= COVERAGE_DATA.length ? end.exec(code) : null;
    if (!found)
        return undefined;
    const text = code.slice(start, found.index);
    let data;
    try {
        data = require("node:vm").runInNewContext(`(${text})`, Object.create(null), { timeout: 1000 });
    } catch {
        return undefined;
    }
    return { name: header[1], hash: header[2], hashAt: header.index + header[0].length - header[2].length - 2, start, text, data };
}

// The offset of each line's start in a text.
function lineStarts(text) {
    const starts = [0];
    for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", at + 1))
        starts.push(at + 1);
    return starts;
}

// Each item of a coverage table as the text of the author's it covers: its
// kind's items in order, each a key that equals the author's item's.
function itemKeys(data, place) {
    const range = (loc) => (loc?.start?.line === undefined ? "implicit" : place(loc));
    const keys = (map, key) => Object.keys(map).map((id) => key(map[id]));
    return {
        s: keys(data.statementMap ?? {}, (loc) => range(loc)),
        f: keys(data.fnMap ?? {}, (fn) => range(fn.loc)),
        b: keys(data.branchMap ?? {}, (branch) => {
            const locations = branch.locations.map(range);
            return locations.some((location) => location === null) ? null : `${branch.type} ${locations.join("|")}`;
        }),
    };
}

function istanbulAsAuthor(copyCode, authorCode, layout, copyText) {
    const copy = coverageTable(copyCode);
    const own = coverageTable(authorCode);
    if (!copy || !own || copy.name !== own.name)
        return undefined;
    const { source, startOf, endOf } = layout;
    const authorLines = lineStarts(source);
    const copyLines = lineStarts(copyText);
    // An item's text, without the parentheses around it and the space
    // inside them: Istanbul's place of a parenthesized node leaves them
    // out, and a probe that wraps one starts before the author's `(`.
    const key = (start, end) => {
        for (;;) {
            while (start < end && /\s/.test(source[start]))
                start += 1;
            while (end > start && /\s/.test(source[end - 1]))
                end -= 1;
            if (end - start < 2 || source[start] !== "(" || source[end - 1] !== ")")
                return `${start}-${end}`;
            start += 1;
            end -= 1;
        }
    };
    const authorKeys = itemKeys(own.data, (loc) =>
        key(authorLines[loc.start.line - 1] + loc.start.column, authorLines[loc.end.line - 1] + loc.end.column));
    // In the copy, from the author's first character in the item to after
    // its last; none where the item has none of the author's text.
    const copyKeys = itemKeys(copy.data, (loc) => {
        const from = copyLines[loc.start.line - 1] + loc.start.column;
        const to = copyLines[loc.end.line - 1] + loc.end.column;
        let start = -1;
        let end = -1;
        for (let unit = from; unit < to && start < 0; unit++)
            start = startOf[unit] ?? -1;
        for (let unit = to - 1; unit >= from && end < 0; unit--)
            end = endOf[unit] ?? -1;
        return start < 0 || end < 0 ? null : key(start, end);
    });
    // Each counter of the copy's, the author's item it counts or none.
    const counts = {};
    for (const kind of ["s", "f", "b"]) {
        const wanted = authorKeys[kind];
        const counted = new Map();
        let next = 0;
        copyKeys[kind].forEach((found, id) => {
            if (next < wanted.length && found === wanted[next])
                counted.set(id, next++);
        });
        if (next !== wanted.length)
            return undefined;
        counts[kind] = counted;
    }
    // The author's table on as many lines as the copy's took, so the lines
    // after it stay where the transformer's map places them.
    const lines = copy.text.split("\n").length;
    const table = `${own.text.replace(/\n\s*/g, " ")}${"\n".repeat(lines - 1)}`;
    let out = `${copyCode.slice(0, copy.hashAt)}${own.hash}${copyCode.slice(copy.hashAt + own.hash.length, copy.start)}${table}`;
    // Counters keep their columns: a renumbered one is padded inside its
    // brackets, and one that counts nothing becomes a `0` of its width.
    const counter = new RegExp(`\\b${copy.name}\\(\\)\\.(s|f|bT|b)\\[(\\d+)\\]((?:\\[\\d+\\])?\\+\\+)`, "g");
    out += copyCode.slice(copy.start + copy.text.length).replace(counter, (whole, kind, id, tail) => {
        const to = counts[kind === "bT" ? "b" : kind].get(Number(id));
        if (to === undefined)
            return `0${" ".repeat(whole.length - 1)}`;
        const renumbered = `${copy.name}().${kind}[${to}`;
        return `${renumbered}${" ".repeat(whole.length - tail.length - renumbered.length - 1)}]${tail}`;
    });
    return out;
}

module.exports = { istanbulAsAuthor, layoutOfCode, rewriteV8Coverage, vitestV8ThroughCopy };
