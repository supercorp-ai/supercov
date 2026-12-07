"use strict";
// Supercov's Jest transformer, put in front of each of the project's own by
// the configuration the preload substitutes (jest.config.mjs). It hands the
// project's transformer the instrumented copy with one change to its source
// map, and only when Jest is what loads the file.
//
// Jest's coverage (babel-plugin-istanbul) reads the copy through its map,
// and without Supercov it reads the source's own positions: a statement that
// ends at its line's end ends there. istanbul finds such an end only where
// the map has a position at the source line's end. Vite's map of a file
// without Supercov has none there, and Vitest reads a range ending at a line's
// end as running past it; the copy's map keeps Vite's way, and this gives
// Jest its own: each line of the copy that maps to a line of the source also
// maps, one column past its end, to that source line's end.
//
// CommonJS on purpose: Jest requires a transformer.
const { createRequire } = require("node:module");
const { resolve } = require("node:path");

const MARKER = "\n//# sourceMappingURL=data:application/json;base64,";
const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const DIGIT = new Map([...BASE64].map((character, value) => [character, value]));

function decode(mappings) {
    const lines = [];
    const state = [0, 0, 0, 0, 0];
    for (const text of mappings.split(";")) {
        const segments = [];
        state[0] = 0;
        for (const segment of text ? text.split(",") : []) {
            const fields = [];
            let value = 0;
            let shift = 0;
            for (const character of segment) {
                const digit = DIGIT.get(character);
                value += (digit & 31) << shift;
                if (digit & 32) {
                    shift += 5;
                    continue;
                }
                fields.push(value & 1 ? -(value >>> 1) : value >>> 1);
                value = 0;
                shift = 0;
            }
            const absolute = fields.map((delta, index) => (state[index] += delta));
            segments.push(absolute);
        }
        lines.push(segments);
    }
    return lines;
}

function encode(lines) {
    const state = [0, 0, 0, 0, 0];
    const vlq = (number) => {
        let value = number < 0 ? (-number << 1) | 1 : number << 1;
        let out = "";
        do {
            let digit = value & 31;
            value >>>= 5;
            if (value > 0)
                digit |= 32;
            out += BASE64[digit];
        } while (value > 0);
        return out;
    };
    return lines.map((segments) => {
        state[0] = 0;
        return segments.map((segment) => segment.map((value, index) => {
            const delta = value - state[index];
            state[index] = value;
            return vlq(delta);
        }).join("")).join(",");
    }).join(";");
}

// The copy's map with each line's end mapped, or `undefined` when the text
// carries no map of Supercov's.
function withLineEnds(code) {
    const inline = inlineMap(code);
    if (!inline)
        return undefined;
    const { at, end, map } = inline;
    const content = map?.sourcesContent?.[0];
    if (typeof content !== "string" || typeof map.mappings !== "string")
        return undefined;
    const sourceLines = content.split("\n");
    const codeLines = code.slice(0, at).split("\n");
    const lines = decode(map.mappings);
    for (let line = 0; line < lines.length && line < codeLines.length; line++) {
        const segments = lines[line];
        const last = segments.findLast((segment) => segment.length >= 4);
        if (!last)
            continue;
        const [, source, sourceLine] = last;
        const text = sourceLines[sourceLine];
        if (text === undefined)
            continue;
        // UTF-16 columns, as the map counts them.
        segments.push([codeLines[line].length + 1, source, sourceLine, text.length]);
    }
    map.mappings = encode(lines);
    return `${code.slice(0, at)}${MARKER}${Buffer.from(JSON.stringify(map), "utf8").toString("base64")}${code.slice(end)}`;
}

// The copy's inline map: where its comment starts and its base64 ends, and
// the map. Text a transformer added after it stays where it is.
function inlineMap(code) {
    const at = code.lastIndexOf(MARKER);
    if (at < 0)
        return undefined;
    const start = at + MARKER.length;
    const end = start + /^[A-Za-z0-9+/=]*/.exec(code.slice(start))[0].length;
    try {
        return { at, end, map: JSON.parse(Buffer.from(code.slice(start, end), "base64").toString("utf8")) };
    } catch {
        return undefined;
    }
}

// The map Supercov's text in a copy carries, read from its inline comment.
function copyMapOf(code) {
    return inlineMap(code)?.map;
}

// The project transformer's map of its output into the copy, composed with
// the copy's own map into the source: each position of the output maps where
// the copy's position maps, and a position in Supercov's text maps to
// nothing. A transformer that compiles what it is given and reads no map in
// it (ts-jest, @swc/jest) leaves Jest reading its output as the copy, and
// Jest counted Supercov's probes as the author's code.
function composed(outer, inner, copy, output = "") {
    const innerLines = decode(inner.mappings);
    const copyLines = copy.split("\n");
    const sourceLines = (inner.sourcesContent?.[0] ?? "").split("\n");
    const outputLines = output.split("\n");
    // The copy's token at or before a position.
    const tokenAt = (line, at) => {
        let found;
        for (const candidate of innerLines[line] ?? []) {
            if (candidate[0] > at)
                break;
            found = candidate;
        }
        return found;
    };
    // Where a position of the copy is the source's own text, its place in the
    // source: the text from the token before it to it is the source's too.
    const authored = (line, at) => {
        const found = tokenAt(line, at);
        if (!found || found.length < 4)
            return undefined;
        const offset = at - found[0];
        const same = (copyLines[line] ?? "").slice(found[0], at + 1) ===
            (sourceLines[found[2]] ?? "").slice(found[3], found[3] + offset + 1);
        return same ? [found[1], found[2], found[3] + offset] : undefined;
    };
    const lines = decode(outer.mappings).map((segments, outputLine) => segments.map((segment) => {
        if (segment.length < 4)
            return [segment[0]];
        const [column, , line, at] = segment;
        const here = authored(line, at);
        if (here)
            return [column, ...here];
        // Where a compiler maps a statement's end (the end of an output
        // line) just past the author's text: just past it in the source.
        const before = at > 0 ? authored(line, at - 1) : undefined;
        if (before && column >= (outputLines[outputLine] ?? "").length)
            return [column, before[0], before[1], before[2] + 1];
        // Supercov's text where the copy's map places it (text opening around
        // the author's at where the author's begins, closing text at the
        // author's last character), and nowhere in Supercov's statements.
        const found = tokenAt(line, at);
        return found && found.length >= 4 ? [column, found[1], found[2], found[3]] : [column];
    }));
    return {
        version: 3,
        sources: inner.sources,
        sourcesContent: inner.sourcesContent,
        names: [],
        mappings: encode(lines),
    };
}

// A map as a transformer gave it: an object, or its JSON.
function parsedMap(map) {
    try {
        const parsed = typeof map === "string" ? JSON.parse(map) : map;
        return typeof parsed?.mappings === "string" ? parsed : undefined;
    } catch {
        return undefined;
    }
}

// A map of the copy, composed; one already into the source (babel-jest reads
// the copy's map and composes it itself) is left as it is.
function intoSource(map, copyMap, copy, output) {
    return map.sourcesContent?.[0] === copyMap.sourcesContent?.[0] ? undefined : composed(map, copyMap, copy, output);
}

// The inline map that ends a transformer's code (ts-jest gives its map only
// there), and where its comment starts.
const INLINE = /\n\/\/# sourceMappingURL=data:application\/json[^,]*;base64,([A-Za-z0-9+/=]+)\s*$/;

// The project transformer's result with its map of the copy composed with the
// copy's own, given as a map or inline in its code.
function throughCopy(result, copyMap, copy) {
    if (!copyMap || !result)
        return result;
    if (typeof result === "object" && result.map) {
        const map = parsedMap(result.map);
        const into = map && intoSource(map, copyMap, copy, typeof result.code === "string" ? result.code : "");
        return into ? { ...result, map: into } : result;
    }
    const code = typeof result === "string" ? result : result.code;
    const inline = typeof code === "string" ? INLINE.exec(code) : null;
    if (!inline)
        return result;
    const map = parsedMap(Buffer.from(inline[1], "base64").toString("utf8"));
    const into = map && intoSource(map, copyMap, copy, code.slice(0, inline.index));
    if (!into)
        return result;
    const rewritten = `${code.slice(0, inline.index)}${MARKER}${Buffer.from(JSON.stringify(into), "utf8").toString("base64")}\n`;
    return typeof result === "string" ? rewritten : { ...result, code: rewritten };
}

// Istanbul's coverage of the copy, as Istanbul gives it of the author's file.
// A transformer that instruments what it is given (babel-jest, with
// babel-plugin-istanbul) counted the copy's nodes: Supercov's probes were
// statements and branches of their own, a probe's wrapper moved where a
// branch's arm starts, and Jest read the rest through the copy's map, which
// left out what Istanbul keeps of each item without one (its `line`) and
// placed a function's or an arm's end inexactly. So the transformer
// instruments the author's file too, and the copy's code keeps its counters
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

// The project's transformer this one stands in front of, loaded as Jest
// loads it: from the project's root, or beside Jest's own packages.
function delegateOf(config) {
    const { delegate, options } = config ?? {};
    const bases = [createRequire(resolve(config?.rootDir ?? process.cwd(), "package.json"))];
    if (config?.jestConfigPath)
        bases.push(createRequire(config.jestConfigPath));
    let loaded;
    let first;
    for (const base of bases) {
        try {
            loaded = base(delegate);
            break;
        } catch (error) {
            first ??= error;
        }
    }
    if (!loaded)
        throw first;
    loaded = loaded.default ?? loaded;
    return typeof loaded.createTransformer === "function" ? loaded.createTransformer(options) : loaded;
}

function createTransformer(config) {
    const transformer = delegateOf(config);
    const handOver = (options) => ({ ...options, transformerConfig: config?.options ?? {} });
    // What Jest reads without Supercov decides the copy each transformer is
    // given. One that instruments its own output (babel-jest) is read at the
    // code's own positions, as a copy with each line's end mapped reads; any
    // other's output Jest instruments and reads through the map it returned,
    // composed with the copy's, or, with none, at the code's own positions.
    const handIn = (source) => (transformer.canInstrument && withLineEnds(source)) || source;
    // A transformer that instruments the copy is handed the author's file
    // too, and its coverage table goes in the copy's code
    // (istanbulAsAuthor); only where Jest collects coverage.
    const layoutFor = (source, path, options) => {
        if (!options?.instrument || !transformer.canInstrument)
            return undefined;
        try {
            return require("./v8Coverage.cjs").layoutOfCode(path, source);
        } catch {
            return undefined;
        }
    };
    const asAuthor = (result, own, layout, source) => {
        const code = typeof result === "string" ? result : result?.code;
        const authorCode = typeof own === "string" ? own : own?.code;
        const rewritten = typeof code === "string" && typeof authorCode === "string" ? istanbulAsAuthor(code, authorCode, layout, source) : undefined;
        if (rewritten === undefined)
            return result;
        return typeof result === "string" ? rewritten : { ...result, code: rewritten };
    };
    const processed = (source, path, options) => {
        const result = transformer.process(handIn(source), path, handOver(options));
        const layout = layoutFor(source, path, options);
        return layout ? asAuthor(result, transformer.process(layout.source, path, handOver(options)), layout, source) : result;
    };
    const processedAsync = async (source, path, options) => {
        const result = await transformer.processAsync(handIn(source), path, handOver(options));
        const layout = layoutFor(source, path, options);
        return layout ? asAuthor(result, await transformer.processAsync(layout.source, path, handOver(options)), layout, source) : result;
    };
    const handBack = (result, source) => {
        const copyMap = copyMapOf(source);
        const through = throughCopy(result, copyMap, source);
        if (through !== result || transformer.canInstrument)
            return through;
        const code = typeof result === "string" ? result : result?.code;
        const ends = typeof code === "string" && code.includes(MARKER) ? withLineEnds(code) : undefined;
        if (!ends)
            return result;
        return typeof result === "string" ? ends : { ...result, code: ends };
    };
    const transformer_ = {
        canInstrument: transformer.canInstrument,
        getCacheKey: transformer.getCacheKey &&
            ((source, path, options) => `supercov-copy-map:${transformer.getCacheKey(source, path, handOver(options))}`),
        getCacheKeyAsync: transformer.getCacheKeyAsync &&
            (async (source, path, options) => `supercov-copy-map:${await transformer.getCacheKeyAsync(source, path, handOver(options))}`),
        process: transformer.process && ((source, path, options) => handBack(processed(source, path, options), source)),
        processAsync: transformer.processAsync && (async (source, path, options) => handBack(await processedAsync(source, path, options), source)),
    };
    for (const name of Object.keys(transformer_))
        if (transformer_[name] === undefined)
            delete transformer_[name];
    return transformer_;
}

module.exports = { composed, createTransformer, istanbulAsAuthor, withLineEnds };
