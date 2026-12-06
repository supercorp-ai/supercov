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
    const at = code.lastIndexOf(MARKER);
    if (at < 0)
        return undefined;
    let map;
    try {
        map = JSON.parse(Buffer.from(code.slice(at + MARKER.length).trim(), "base64").toString("utf8"));
    } catch {
        return undefined;
    }
    const content = map.sourcesContent?.[0];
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
    return `${code.slice(0, at)}${MARKER}${Buffer.from(JSON.stringify(map), "utf8").toString("base64")}\n`;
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
    const transformer_ = {
        canInstrument: transformer.canInstrument,
        getCacheKey: transformer.getCacheKey &&
            ((source, path, options) => `supercov-line-ends:${transformer.getCacheKey(source, path, handOver(options))}`),
        getCacheKeyAsync: transformer.getCacheKeyAsync &&
            (async (source, path, options) => `supercov-line-ends:${await transformer.getCacheKeyAsync(source, path, handOver(options))}`),
        process: transformer.process &&
            ((source, path, options) => transformer.process(withLineEnds(source) ?? source, path, handOver(options))),
        processAsync: transformer.processAsync &&
            ((source, path, options) => transformer.processAsync(withLineEnds(source) ?? source, path, handOver(options))),
    };
    for (const name of Object.keys(transformer_))
        if (transformer_[name] === undefined)
            delete transformer_[name];
    return transformer_;
}

module.exports = { createTransformer, withLineEnds };
