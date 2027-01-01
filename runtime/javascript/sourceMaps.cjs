"use strict";
// The copies' source maps, for a process that comes to need one: it prints a
// stack, asks Node for a map, or an assertion fails. Until then the module
// hooks hold them (moduleHooks.cjs says why).
const { Buffer } = require("node:buffer");
const Module = require("node:module");
const { isAbsolute, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { inspect } = require("node:util");
const vm = require("node:vm");
const { callSites, compile, files, heldFile, maps, part, pathOf } = require("./processStart.cjs");
const { LINKING } = require("./moduleHooks.cjs");

const [major, minor] = process.versions.node.split(".").map(Number);
// Supercov has Node map the project's files, not those of packages.
const SUPPORT = { nodeModules: false, generatedCode: true };
const setSupport = maps.setSourceMapsSupport ?? Module.setSourceMapsSupport;
/** Runs `work` with Node reading source maps. */
function withMaps(work) {
    const before = Module.getSourceMapsSupport();
    if (before.enabled)
        return work();
    const { holding } = maps;
    setSupport(true, SUPPORT);
    try {
        return work();
    }
    finally {
        // Unless what it ran has Node read them from here on.
        if (maps.holding === holding)
            setSupport(false, before);
    }
}
/** Gives Node a file's map. Node has it for as long as the module given back is there. */
function give(url, text) {
    const module = new Module(url);
    Reflect.apply(compile, module, [text, url, "commonjs"]);
    return module;
}
/** A blank copy with the same line lengths, in UTF-16 code units. */
function blankLines(code) {
    // Preserve Unicode line separators where the file has them. Otherwise
    // every output character fits in a byte. Only the newlines need copying.
    if (code.includes("\u2028") || code.includes("\u2029"))
        return code.replace(/[^\n\u2028\u2029]/g, " ");
    const spaces = Buffer.alloc(code.length, 32);
    for (let at = code.indexOf("\n"); at >= 0; at = code.indexOf("\n", at + 1))
        spaces[at] = 10;
    return spaces.toString("latin1");
}
/** Gives Node the map of a file that is held, as if it had read it there. */
function giveFile(name, file) {
    // A map Node hands out says how long the file's lines are: the code is
    // there for that, blank, and nothing of it runs.
    file.given ||= give(name.startsWith("file:") ? name : pathToFileURL(name).href, blankLines(file.code) + file.map);
}
function giveNode(name) {
    const file = heldFile(name);
    if (file !== undefined)
        withMaps(() => giveFile(name, file));
}
function giveAll() {
    for (const [name, file] of maps.held)
        giveFile(name, file);
}
/** Node reads maps itself from here on. */
function release() {
    maps.holding = false;
    setSupport(true, SUPPORT);
    giveAll();
}
/** `util.getCallSites` for the function that calls this. */
function mappedCallSites(getCallSites, args) {
    if (maps.holding)
        withMaps(giveAll);
    // As many as were asked for, which is not one number where none is given,
    // and no frame of the two functions this adds.
    const { length } = getCallSites(...args);
    const options = typeof args[0] === "object" ? args[0] : args[1];
    return getCallSites(Math.min(length + 2, 200), ...(options?.sourceMap === undefined ? [] : [{ sourceMap: options.sourceMap }])).slice(2);
}

// ---- What the author wrote ------------------------------------------------

const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const DIGITS = new Uint8Array(128);
for (let digit = 0; digit < 64; digit += 1)
    DIGITS[BASE64.charCodeAt(digit)] = digit;
const COMMA = 44;
const SEMICOLON = 59;
// Some Node versions treat a final one-field segment as if three zero
// deltas followed it. Ask only when we encounter one, once per process.
let mapsLastColumn;
function mapsTail() {
    return mapsLastColumn ??= new Module.SourceMap({
        version: 3, sources: ["a.js"], names: [], mappings: "AAAA,C",
    }).findEntry(0, 1).originalSource !== undefined;
}
/**
 * A source map that is read as far as the lines it is asked for. Node's
 * `SourceMap` answers the same, but first makes an object of each place in
 * the file, and a stack names a few.
 */
class LineMap {
    // Where each line read so far starts, with the last place before it, and
    // the last place of all once that is known.
    #lines = [{ at: 0, source: 0, line: 0, column: 0, isMapped: false }];
    #end;
    constructor(payload) {
        this.payload = payload;
    }
    /** What the map has last at or before a place of the file: the line and the column count from zero. */
    findEntry(line, column) {
        const lines = this.#lines;
        const { mappings, sources } = this.payload;
        while (lines.length <= line && this.#end === undefined) {
            const end = this.#follow(lines.at(-1), Infinity);
            if (end.at < mappings.length)
                lines.push({ ...end, at: end.at + 1 });
            else
                this.#end = end;
        }
        const found = line < lines.length ? this.#follow(lines[line], column) : this.#end;
        return found.isMapped ? { originalSource: sources[found.source], originalLine: found.line, originalColumn: found.column } : {};
    }
    /** From the start of a line to its last place at or before `until`. */
    #follow({ at, source, line, column, isMapped }, until) {
        const { mappings } = this.payload;
        const { length } = mappings;
        const moved = [0, 0, 0, 0, 0];
        let own = 0;
        while (at < length && mappings.charCodeAt(at) !== SEMICOLON) {
            if (mappings.charCodeAt(at) === COMMA) {
                at += 1;
                continue;
            }
            let next = at;
            let fields = 0;
            let unit;
            do {
                let value = 0;
                let shift = 0;
                let digit;
                do {
                    digit = DIGITS[mappings.charCodeAt(next)];
                    next += 1;
                    value |= (digit & 31) << shift;
                    shift += 5;
                } while (digit & 32);
                moved[fields] = value & 1 ? -(value >>> 1) : value >>> 1;
                fields += 1;
                unit = mappings.charCodeAt(next);
            } while (next < length && unit !== COMMA && unit !== SEMICOLON);
            if (own + moved[0] > until)
                break;
            own += moved[0];
            at = next;
            if (fields > 1) {
                source += moved[1];
                line += moved[2];
                column += moved[3];
            }
            isMapped = fields > 1 || (at === length && mapsTail());
        }
        return { at, source, line, column, isMapped };
    }
}
/** The map of a held file: Node's, if it was given that, or one for Supercov alone. */
function ownMap(name, file) {
    if (file.sourceMap === undefined && file.given)
        file.sourceMap = Module.findSourceMap(name);
    if (file.sourceMap === undefined) {
        const text = String(file.map);
        file.sourceMap = new LineMap(JSON.parse(Buffer.from(text.slice(text.indexOf(",") + 1), "base64").toString("utf8")));
    }
    return file.sourceMap;
}
/**
 * The author's place of what a file has at `line` and `column`: the file its
 * map names there, that file's text if the map has it, and the line and the
 * column. All count from one, as in a stack. Undefined where no map says.
 *
 * With `callsOwn`, a function of Supercov's is called there. Of an assertion
 * with an `await` in it that is one another returned, which V8 has at the
 * parenthesis: the author's own call is at the name.
 */
function authoredPlace(name, line, column, callsOwn = false) {
    const held = heldFile(name);
    const map = held === undefined ? Module.findSourceMap(name) : ownMap(name, held);
    const entry = map?.findEntry(line - 1, column - 1);
    if (entry?.originalSource === undefined || entry.originalLine === undefined)
        return undefined;
    const { sources, sourcesContent } = map.payload;
    const { originalSource } = entry;
    const file = held === undefined ? sourcePath(originalSource, name) : heldSource(held, originalSource, name);
    const text = sourcesContent?.[sources.indexOf(originalSource)];
    let at = entry.originalColumn;
    if (callsOwn) {
        const written = lineOf(text, entry.originalLine + 1);
        if (written?.[at] === "(")
            at = /[\w$\u0080-\uffff]+\s*$/.exec(written.slice(0, at))?.index ?? at;
    }
    return { file, text, line: entry.originalLine + 1, column: at + 1 };
}
/** The path of a map's `source`, which can be named from the file that has the map. */
function sourcePath(source, name) {
    if (isAbsolute(source))
        return source;
    const { href } = new URL(source, name.startsWith("file:") ? name : pathToFileURL(name).href);
    return href.startsWith("file:") ? fileURLToPath(href) : href;
}
/** The same of a held file, asked for each of its places: most have one source. */
function heldSource(held, source, name) {
    const paths = held.sources ??= new Map();
    if (!paths.has(source))
        paths.set(source, sourcePath(source, name));
    return paths.get(source);
}
const lineOf = (text, line) => text?.split(/\r?\n/, line)[line - 1];
const OWN_DIRECTORY = __dirname + sep;
let ownName;
/** Whether a stack's name for a file is that of one of Supercov's. */
function isOwn(name) {
    if (typeof name !== "string")
        return false;
    // Most of them are of one script.
    if (name === ownName)
        return true;
    if (pathOf(name)?.startsWith(OWN_DIRECTORY) !== true)
        return false;
    ownName = name;
    return true;
}

/** A stack as Node writes it, with each frame of a held file where the author has it. */
function stackOf(error, trace) {
    const frames = [];
    let above;
    for (const site of trace) {
        const name = site?.getFileName?.();
        frames.push(authoredFrame(site, name, above));
        above = name;
    }
    // Node's own formatter makes each frame a string, as these are.
    const stack = maps.nodeStack(error, frames);
    if (trace[0]?.getFileName?.() === LINKING)
        correctImport(error, stack);
    return stack;
}
/** A frame in the file `name`, under one in the file `above`. */
function authoredFrame(site, name, above) {
    const origin = typeof name === "string" ? undefined : site?.getEvalOrigin?.();
    if (origin !== undefined)
        return authoredOrigin(String(site));
    const file = heldFile(name);
    const [line, column] = file === undefined ? [] : [site.getLineNumber(), site.getColumnNumber()];
    if (!line || !column)
        return site;
    const callsOwn = isOwn(above);
    // The stacks of a program name the same few places over and over, each
    // file by one name, but for one that is both imported and required.
    if (file.seenAs !== name) {
        file.seenAs = name;
        file.seen = new Map();
    }
    const key = (line * 0x1000000 + column) * 2 + Number(callsOwn);
    let seen = file.seen.get(key);
    if (seen === undefined)
        file.seen.set(key, seen = { written: `${name}:${line}:${column}`, authored: authoredName(name, line, column, callsOwn) });
    const { written, authored } = seen;
    if (authored === undefined)
        return site;
    const text = String(site);
    const at = text.lastIndexOf(written);
    return at < 0 ? text : text.slice(0, at) + authored + text.slice(at + written.length);
}
/** A frame of code that was evaluated: `eval (eval at run (/app/a.js:3:5), <anonymous>:1:7)`. */
function authoredOrigin(text) {
    for (let at = text.indexOf(" ("); at >= 0; at = text.indexOf(" (", at + 2)) {
        const [written, file, line, column] = /^(.+?):(\d+):(\d+)\)/.exec(text.slice(at + 2)) ?? [];
        const place = written && authoredName(file, Number(line), Number(column));
        if (place)
            text = `${text.slice(0, at + 2)}${place})${text.slice(at + 2 + written.length)}`;
    }
    return text;
}
/** A place in a held file as a stack of the author's own run has it: an ES module by its URL. */
function authoredName(name, line, column, callsOwn) {
    const place = heldFile(name) && authoredPlace(name, line, column, callsOwn);
    return place ? `${fileAs(name, place.file)}:${place.line}:${place.column}` : undefined;
}
/** The author's file as a stack that has the copy's by `name` would have it. */
const fileAs = (name, file) => name.startsWith("file:") && isAbsolute(file) ? pathToFileURL(file).href + (/[?#].*$/.exec(name)?.[0] ?? "") : file;

// ---- The line above a stack -----------------------------------------------

/**
 * What Node notes of where an error is, to print above its stack: the file
 * and the line, the line's text, and marks below the place. It marks nothing
 * past a line's thousandth column or so.
 */
const NOTED = /^(.+):(\d+)\n(.*)\n([ \t]*)(\^*)\n/;
/** The same as the author's file has it, if Node noted a line of the copy. */
function authoredNote(noted, error, stack) {
    const [written, name, number, text, indent, marks] = NOTED.exec(noted) ?? [];
    const file = heldFile(name);
    const line = Number(number);
    if (file === undefined || lineOf(file.code, line) !== text)
        return undefined;
    const [at, length] = marks ? [indent.length, marks.length] : importIn(text, error.message) ?? [undefined, 1];
    // An error that is thrown is from the first frame of its stack.
    const place = at === undefined ? frameIn(stack, name) : authoredPlace(name, line, at + 1);
    const own = lineOf(place?.text, place?.line);
    if (!own)
        return undefined;
    const below = own.slice(0, place.column - 1).replace(/[^\t]/g, " ") + "^".repeat(length);
    return { name, written, file: fileAs(name, place.file), inFile: (file) => `${file}:${place.line}\n${own}\n${below}\n` };
}
/** Where a line names what its import did not find, and for how long. */
function importIn(line, message) {
    const [, from, missing] = /^The requested module '(.*?)' (?:does not provide an export named|contains conflicting star exports for name) '(.*?)'(?: with |$)/.exec(message) ?? [];
    if (missing === undefined)
        return undefined;
    // In what comes before the name of the module.
    const module = [...line.matchAll(/(['"])(.*?)\1/g)].find(([, , text]) => text === from);
    const before = line.slice(0, module?.index);
    const words = [...before.matchAll(/(['"]).*?\1|[\p{ID_Continue}$]+/gu)];
    const word = words.findLast(([text]) => text === missing || text.slice(1, -1) === missing) ??
        // A default import has a name of its own.
        words[words.findLastIndex(([text]) => text === "import") + 1];
    if (word === undefined)
        return undefined;
    // An export is marked with the name it is given.
    const end = word.index + word[0].length;
    const renamed = /\bexport\s*\{[^}]*$/.test(before.slice(0, word.index)) && /^\s+as\s+(?:(['"]).*?\1|[\p{ID_Continue}$]+)/u.exec(before.slice(end));
    return [word.index, word[0].length + (renamed ? renamed[0].length : 0)];
}
/** The place of the first frame of `stack` in the author's file whose copy is `name`. */
function frameIn(stack, name) {
    const { sources: [source], sourcesContent } = ownMap(name, heldFile(name)).payload;
    const file = sourcePath(source, name);
    for (const [, frame, line, column] of stack.matchAll(/^ +at (?:.*\(|async )?(.+):(\d+):(\d+)\)?$/gm))
        if (pathOf(frame) === file)
            return { file, text: sourcesContent?.[0], line: Number(line), column: Number(column) };
    return undefined;
}

/**
 * Of an error that says what an import did not find, Node puts the line of
 * the import before the stack. It is the copy's line, with what Supercov
 * added there, and becomes the author's as Node puts it there.
 */
let nameAuthored;
function correctImport(error, stack) {
    const settle = (value) => Object.defineProperty(error, "stack", { configurable: true, enumerable: false, writable: true, value });
    let waiting = true;
    Object.defineProperty(error, "stack", {
        configurable: true,
        enumerable: false,
        get: () => stack,
        set(value) {
            waiting = false;
            settle(value);
            const note = authoredNote(value, error, stack);
            if (note === undefined)
                return;
            const under = (file) => note.inFile(file) + value.slice(note.written.length);
            if (major !== 22)
                return settle(under(note.file));
            // Node 22 reads the importing module's URL here at once, to look
            // for what that imports: the copy's.
            settle(under(note.name));
            nameAuthored = () => error.stack === under(note.name) && settle(under(note.file));
            queueMicrotask(nameAuthored);
        },
    });
    // Node does that at once, if it does.
    queueMicrotask(() => waiting && settle(stack));
}

/**
 * Before Node prints the error that ends the process. Of an ES module that
 * fails while the program waits for it (one that is required, and from Node
 * 26.14 on any), Node notes the line then, to print it now: the copy's, as no
 * map was read. A program can neither read nor change that note. Node puts it
 * before the stack of an error that leaves a script, though, and prints
 * nothing above such a stack.
 */
function correctFatal(error) {
    const { message, stack } = error;
    const frames = (text) => text.indexOf("\n    at", text.indexOf(message) + message.length);
    // Node puts brackets around one that has none.
    if (frames(stack) < 0)
        return;
    // It prints an error of a class by the name of the class, but only where
    // the stack begins with the error's name.
    const shown = inspect(error, { customInspect: false });
    try {
        // A script's line that says this is not noted itself.
        new vm.Script("throw error; // node-do-not-add-exception-line").runInNewContext({ error });
    }
    catch {
        nameAuthored?.();
        const { stack: noted } = error;
        if (noted === stack)
            return;
        const note = authoredNote(noted, error, stack);
        const above = note === undefined ? noted.slice(0, noted.length - stack.length) : `${note.inFile(note.file)}\n`;
        error.stack = above + shown.slice(0, frames(shown)) + stack.slice(frames(stack));
    }
}

// Since these versions Node has the line of a failed assertion from V8, and
// from the map of its file where it reads maps. Before, it opened the file the
// call is in, and read on from there.
const LINE_BY_MAP = major >= 25 || (major === 24 && minor >= 9) || (major === 22 && minor >= 21);
const FALSY = "The expression evaluated to a falsy value:";
const PLACE = "file:///supercov/assertion";
let placed;
/**
 * What Node says of a failed `assert(value)`: the call, as the file has it
 * that called `ok`. An adapter's caller has it called from a file of
 * Supercov's, so it is called here once more, from code that says it is
 * where the author's call is. Undefined where that is not known. `above` is
 * the adapter's function, which the author called.
 */
function assertionText(ok, value, above) {
    let callsOwn = false;
    for (const site of callSites(above, 30) ?? []) {
        const name = site.getFileName();
        if (isOwn(name))
            callsOwn = true;
        else if (typeof name !== "string" || !name.startsWith("node:"))
            return pathOf(name) && textAt(ok, value, name, site, callsOwn);
        else if (!callsOwn)
            return undefined;
    }
    return undefined;
}
function textAt(ok, value, name, site, callsOwn) {
    const path = pathOf(name);
    const place = authoredPlace(name, site.getLineNumber(), site.getColumnNumber(), callsOwn) ??
        { line: site.getLineNumber(), column: site.getColumnNumber() };
    const file = part("./sourceText.cjs").authoredFile(path);
    let line;
    try {
        line = lineOf(place.text ?? files.readFileSync(file, "utf8"), place.line);
    }
    catch {
        return undefined;
    }
    if (!line)
        return undefined;
    const column = place.column - 1;
    if (!LINE_BY_MAP)
        return messageOf(ok, value, { filename: name === path ? file : pathToFileURL(file).href, lineOffset: place.line - 1, columnOffset: column });
    const map = JSON.stringify({ version: 3, sources: ["assertion"], sourcesContent: [line], names: [], mappings: `AAA${encoded(column)}` });
    return withMaps(() => {
        placed = give(PLACE, `//# sourceMappingURL=data:application/json;base64,${Buffer.from(map).toString("base64")}`);
        return messageOf(ok, value, { filename: PLACE });
    });
}
function messageOf(ok, value, place) {
    try {
        vm.compileFunction("ok(value)", ["ok", "value"], place)(ok, value);
    }
    catch (error) {
        if (typeof error?.message === "string" && error.message.startsWith(FALSY))
            return error.message;
    }
    return undefined;
}
/** A column as a source map has it. */
function encoded(column) {
    let text = "";
    let rest = column * 2;
    do {
        const digit = rest % 32;
        rest = Math.floor(rest / 32);
        text += BASE64[rest > 0 ? digit + 32 : digit];
    } while (rest > 0);
    return text;
}

module.exports = { __proto__: null, LineMap, assertionText, authoredPlace, correctFatal, giveNode, mappedCallSites, release, stackOf };
