"use strict";
const { findSourceMap } = require("node:module");
const { dirname, isAbsolute, resolve, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { appendEvidenceRecord, atomicWriteFileSync, sha256Hex } = require("./atomic.cjs");
const { callSites, files, heldFile, isMeasured, localFile, maps, part, pathOf, processInstanceToken, writeNodeTestProcessTime } = require("./processStart.cjs");
const { inferTestProvenance, testTags } = require("./provenance.cjs");
const { readFileSync } = files;
const [major, minor] = process.versions.node.split(".").map(Number);

// What a test's record says of its file, the same for each of its tests.
let lastRecorded = {};
function recordedFile(runner, file, kind) {
    if (lastRecorded.runner !== runner || lastRecorded.file !== file || lastRecorded.kind !== kind)
        lastRecorded = {
            runner,
            file,
            kind,
            provenance: inferTestProvenance({ runner, file, explicitKind: kind }),
            // A node:test worker owns a test file. Journals are read in path
            // order, and the first vectors read decide which witnesses a query
            // shows. Order files independently of the workers' names, keeping
            // the writer token and the observations in each file intact.
            journal: runner === "node:test" && file
                ? `node_test-${sha256Hex(file).slice(0, 24)}`
                : runner.replace(/[^A-Za-z0-9_-]/g, "_"),
        };
    return lastRecorded;
}
function runnerTestId(identity) {
    const parts = [
        identity.runner,
        localFile(identity.file) ?? "unknown",
        identity.line ?? 0,
        identity.column ?? 0,
        identity.name,
    ];
    // Preserve existing top-level, uniquely registered test IDs. Nested tests
    // and repeated registrations need more than a shared source/name identity.
    if (identity.role === "setup")
        parts.push("role", "setup");
    if (identity.parentTestId)
        parts.push("parent", identity.parentTestId);
    if (identity.registrationOrdinal)
        parts.push("registration", identity.registrationOrdinal);
    // Titles can themselves contain separator text. Domain-separate and encode
    // the extended identity structurally so it cannot alias a literal title.
    const key = identity.role === "setup" || identity.parentTestId || identity.registrationOrdinal
        ? JSON.stringify(["registration-v2", ...parts])
        : parts.join("\0");
    return `${identity.runner}:${sha256Hex(key).slice(0, 24)}`;
}
function runnerExecutionScope(identity) {
    const testId = runnerTestId(identity);
    const retry = identity.retry ?? 0;
    // Same hazard as the Playwright shim: a pooled runner's fresh workers can
    // share a pid, so the worker identity carries a per-process token.
    const workerId = `${identity.runner}-${process.env["JEST_WORKER_ID"] ?? process.pid}-${processInstanceToken()}`;
    const testKey = sha256Hex(testId).slice(0, 24);
    return {
        version: 1,
        runId: process.env["SUPERCOV_RUN_ID"] ?? "unscoped",
        workerId,
        testId,
        testKey,
        retry,
        // Different processes/worker threads can execute the same registration.
        // Their files must not collide even though the stable test ID is shared.
        attemptId: `${testKey}-${retry}-${processInstanceToken()}`,
    };
}
// A frame's location: a path, then `:line:column`. Bun 1.2 writes a module's
// top-level frame with a line and no column; the column is tried first, as a
// greedy path would otherwise take `file.ts:2:5` for the file `file.ts:2`.
const FRAME_WITH_COLUMN = /(?:^at (?:async )?| \()((?:file:\/\/|\/|[A-Za-z]:[\\/]|\\\\).*):(\d+):(\d+)\)?$/;
const FRAME_WITH_LINE = /(?:^at (?:async )?| \()((?:file:\/\/|\/|[A-Za-z]:[\\/]|\\\\).*):(\d+)\)?$/;
function frameLocation(entry) {
    const match = entry && (FRAME_WITH_COLUMN.exec(entry) ?? FRAME_WITH_LINE.exec(entry));
    return match ? {
        file: match[1],
        line: Number(match[2]),
        ...(match[3] === undefined ? {} : { column: Number(match[3]) }),
    } : undefined;
}
// Where Supercov writes the stacks itself (moduleHooks.cjs), the frames say
// where a call is: a stack costs several times as much to write and to read,
// and has the maps of its files read first. Undefined where Node or a
// formatter of the program's writes them, or code has no file: then a stack
// tells.
function framesAbove(boundary, limit) {
    if (maps.stack === undefined || maps.others || Error.prepareStackTrace !== maps.stack)
        return undefined;
    const sites = callSites(boundary, limit);
    return sites?.some((site) => site.isEval()) ? undefined : sites;
}
// Whether the author's column is the copy's too. What Supercov adds to a line
// of a test file before a place in it has one of Supercov's names or closes a
// wrapper; of a measured file only the map knows what is where.
function asAuthored(file, site) {
    const at = site.getPosition();
    const start = at - site.getColumnNumber() + 1;
    if (isMeasured(file) || (start > 0 && file.code[start - 1] !== "\n"))
        return false;
    return !/[)\]}]|__|\/\*/.test(file.code.slice(start, at));
}
/** Where the author has the call a frame is at, as a stack names it; undefined for a frame in no file. */
function placeOf(site) {
    const name = site.getFileName();
    if (pathOf(name) === undefined)
        return undefined;
    const place = { file: name, line: site.getLineNumber(), column: site.getColumnNumber() };
    const held = heldFile(name);
    if (held === undefined || asAuthored(held, site))
        return place;
    const authored = part("./sourceMaps.cjs").authoredPlace(name, place.line, place.column);
    return authored ? { file: authored.file, line: authored.line, column: authored.column } : place;
}
// From these versions on, Node takes the place of a test through the map it
// has of the file. Told a mapped place, it mapped that once more: each test a
// file run through tsx registers was reported at one line of it, or Node 22.3
// failed on a place its map says nothing of.
const MAPS_PLACES = typeof Bun === "undefined" && (major >= 22 || (major === 20 && minor >= 14));
const placeInCopy = (site) => ({ file: site.getFileName(), line: site.getLineNumber(), column: site.getColumnNumber() });
/** Where Node is to be told a call is, which takes that through each map it was given. */
const toldPlace = (site) => heldFile(site.getFileName())?.given ? placeInCopy(site) : placeOf(site);
/** The same where a stack tells, for a file whose map Node has; undefined for any other. */
function toldByNode(boundary) {
    const [site] = MAPS_PLACES ? callSites(boundary, Math.min(Error.stackTraceLimit, 1)) ?? [] : [];
    const name = site?.getFileName();
    if (pathOf(name) === undefined)
        return undefined;
    const held = heldFile(name);
    return (held === undefined ? findSourceMap(name) : held.given) ? placeInCopy(site) : undefined;
}
/** Where the caller of `boundary` is, for Node to be told. */
function callerLocation(boundary = callerLocation) {
    const sites = framesAbove(boundary, Math.min(Error.stackTraceLimit, 1));
    if (sites !== undefined)
        return (sites.length > 0 && toldPlace(sites[0])) || {};
    const told = toldByNode(boundary);
    if (told !== undefined)
        return told;
    // Omit the registration wrapper by identity. A user file may have the same
    // basename as a runtime adapter. Parse the location suffix, not individual
    // path segments: spaces, parentheses and Unicode are valid filenames.
    try {
        const error = {};
        Error.captureStackTrace(error, boundary);
        if (typeof error.stack !== "string")
            return {};
        return frameLocation(error.stack.split("\n")[1]?.trim()) ?? {};
    }
    catch {
        // Custom formatters must not prevent registration. Missing provenance
        // is explicit, never replaced with an unrelated deeper caller.
        return {};
    }
}
// Where Supercov's own files are: a frame in one of them is no caller.
const OWN_DIRECTORY = __dirname + sep;
// Node loading a module. A frame above one belongs to the file that asked
// for the module, which registered nothing itself: `test/index.js` that
// requires `./a.js` is not where a.js's tests are.
const LOADER_FRAME = /\(node:internal\/modules\/|^at (?:async )?node:internal\/modules\//;
// The test file this process runs, where its runner says: `node --test`
// starts a process for each, and Bun names the one it is loading. Else what
// called.
function runningTest(caller) {
    const file = typeof Bun === "undefined"
        ? process.env.NODE_TEST_CONTEXT === "child-v8" ? process.argv[1] : undefined
        : typeof Bun.main === "string" && isAbsolute(Bun.main) ? Bun.main : undefined;
    return file ? { file } : caller;
}
function projectFile(file) {
    let path = file;
    try {
        if (file.startsWith("file:"))
            path = fileURLToPath(file);
    }
    catch {
        return false;
    }
    return !/[\\/]node_modules[\\/]/.test(path) && !path.startsWith(OWN_DIRECTORY);
}
// The place in the test file, by the frames of a call that registers a test.
function registeredIn(sites) {
    let found;
    let file;
    for (const site of sites) {
        const name = site.getFileName();
        if (typeof name !== "string")
            continue;
        if (name.startsWith("node:internal/modules/"))
            break;
        // One measured file can be made of several.
        const held = heldFile(name);
        const from = held !== undefined && isMeasured(held) ? placeOf(site).file : pathOf(name);
        if (from !== undefined && from !== file && projectFile(from)) {
            found = site;
            file = from;
        }
    }
    return found && placeOf(found);
}
/**
 * Where a test is registered: `caller`, what called the runner, and `test`,
 * the place in the test file that led to it. They are one for `test(...)` in
 * a test file. A library that registers tests for its users calls the runner
 * from node_modules, and a helper of the project's from a file of its own:
 * the test is the file's that called them. A caller can leave no frame at
 * all (Bun drops one that ends in `return test(...)`), or only the library's
 * (a test registered after an await): the test is then the running file's,
 * with no line.
 */
function registrationLocation(boundary = registrationLocation) {
    const limit = Error.stackTraceLimit;
    const sites = framesAbove(boundary, limit > 0 && limit < 100 ? 100 : limit);
    if (sites !== undefined) {
        const caller = (sites.length > 0 && toldPlace(sites[0])) || {};
        return { caller, test: registeredIn(sites) ?? runningTest(caller) };
    }
    let lines;
    try {
        // Far enough to pass a library's own calls. An author who turned
        // stack traces off keeps them off.
        if (typeof limit === "number" && limit > 0 && limit < 100)
            Error.stackTraceLimit = 100;
        const error = {};
        Error.captureStackTrace(error, boundary);
        lines = typeof error.stack === "string" ? error.stack.split("\n").slice(1) : [];
    }
    catch {
        lines = [];
    }
    finally {
        if (Error.stackTraceLimit !== limit)
            Error.stackTraceLimit = limit;
    }
    const caller = frameLocation(lines[0]?.trim()) ?? {};
    let test;
    for (const line of lines) {
        const entry = line.trim();
        if (LOADER_FRAME.test(entry))
            break;
        const location = frameLocation(entry);
        if (location && projectFile(location.file) && location.file !== test?.file)
            test = location;
    }
    return { caller: toldByNode(boundary) ?? caller, test: test ?? runningTest(caller) };
}
/**
 * A compact attempt file names its scope on a writer's first line only; each
 * line without one is the attempt of the line before it.
 */
function inheritingScope() {
    let current;
    return (line) => {
        const record = JSON.parse(line);
        if (record.scope)
            current = record.scope;
        else if (current)
            record.scope = current;
        return record;
    };
}
function readScopedServerEvidence(scope, evidencePath = require("./transport.cjs").serverEvidencePath(scope)) {
    try {
        return readFileSync(evidencePath, "utf8")
            .split("\n")
            .filter(Boolean)
            .map(inheritingScope())
            .filter((record) => record.scope?.attemptId === scope.attemptId);
    }
    catch {
        return [];
    }
}
function writeRunnerEvidence(identity, status, scope, evidenceDirectoryOverride, phases = [], serverEvidenceSource, snapshot = false, durationMs = undefined) {
    const evidenceDirectory = evidenceDirectoryOverride ?? process.env["SUPERCOV_EVIDENCE_DIR"];
    if (!evidenceDirectory)
        return;
    const testFile = localFile(identity.file);
    const kind = process.env["SUPERCOV_TEST_KIND"];
    const recorded = recordedFile(identity.runner, testFile, kind);
    const tags = identity.role ? [] : testTags(identity.tags, [identity.name]);
    const payload = {
        testId: scope.testId,
        scope,
        test: identity.name,
        ...(testFile ? { testFile } : {}),
        title: identity.name.split(" > ").at(-1) ?? identity.name,
        retry: identity.retry ?? 0,
        status,
        ...(typeof durationMs === "number" ? { durationMs: Math.round(durationMs) } : {}),
        ...(identity.role ? { role: identity.role } : {}),
        provenance: tags.length === 0
            ? recorded.provenance
            : inferTestProvenance({ runner: identity.runner, file: testFile, explicitKind: kind, tags }),
        ...(phases.length > 0 ? { phases } : {}),
        runtime: [],
        browser: [],
        server: Array.isArray(serverEvidenceSource) || serverEvidenceSource?.probes
            ? serverEvidenceSource
            : readScopedServerEvidence(scope, serverEvidenceSource),
    };
    // Each attempt journal carries its own scope at every change of
    // writer. Keep those boundaries when copying the events into the test.
    // Only successive uses of the same object can refer back to it.
    if (identity.runner === "node:test" && Array.isArray(payload.server)) {
        let previous;
        for (const record of payload.server) {
            if (previous && record.scope === previous)
                record.scope = "previous";
            else
                previous = record.scope;
        }
    }
    if (snapshot) {
        atomicWriteFileSync(resolve(process.cwd(), evidenceDirectory, `attempt-${scope.attemptId}`, "mcdc.json"), JSON.stringify(payload));
    } else {
        appendEvidenceRecord(resolve(process.cwd(), evidenceDirectory), recorded.journal, payload);
    }
}

// A failing test's stack as its author would have seen it, for the runners
// that print a stack as it is (node:test, AVA).
//
// - A frame of Supercov's is one in a file of its own, straight under a
//   `.supercov` directory or its `node_modules`. The copy lies under a
//   `.supercov` directory too, and every frame in it was once dropped for
//   that: a failing node:test test printed no frame of its own file.
//   `AsyncLocalStorage.run` is Node's frame for running a test under
//   Supercov, and goes with the frames around it.
// - The test ran in the copy, and a frame of a test file named it there.
// - Node names a module's file by its URL and a CommonJS file by its path.
//   A rewritten file is named through its source map, by path either way:
//   `at seal (/home/me/shop/src/crypto.js:3:11)` for `file:///home/…`.
// - What is left is cut to the length the author's limit allows; the
//   runtime made room for its own frames while they were on the stack.
const OWN_FRAME = /[\\/]\.supercov[\\/](?:node_modules[\\/])?[^\\/:]+\.[cm]?js:\d+/u;
const CARRIER_FRAME = /^\s*at AsyncLocalStorage\.run \(node:internal\//u;
const FRAME_PATH = /^(\s*at (?:.*? \()?)((?:\/|[A-Za-z]:[\\/])[^()]*?)(:\d+:\d+\)?)$/u;
const packageTypes = new Map();
function loadedAsModule(file) {
    if (/\.m[jt]sx?$/u.test(file))
        return true;
    if (/\.c[jt]sx?$/u.test(file))
        return false;
    const visited = [];
    let directory = dirname(file);
    let type;
    for (;;) {
        if (packageTypes.has(directory)) {
            type = packageTypes.get(directory);
            break;
        }
        visited.push(directory);
        try {
            type = JSON.parse(readFileSync(resolve(directory, "package.json"), "utf8")).type === "module";
            break;
        }
        catch {
            // No manifest here, or not one that parses: the next directory up.
        }
        const parent = dirname(directory);
        if (parent === directory) {
            type = false;
            break;
        }
        directory = parent;
    }
    for (const seen of visited)
        packageTypes.set(seen, type);
    return type;
}
//
// `whereItRan` leaves each file where the stack has it: for a printer that
// takes its working directory off a frame itself, and would not know the
// project's.
function stackAsWritten(stack, whereItRan = false) {
    const copy = process.env["SUPERCOV_PROJECT_ROOT"];
    const project = whereItRan ? undefined : process.env["SUPERCOV_SOURCE_PROJECT_ROOT"];
    const placed = (text) => copy && project && copy !== project ? text.split(copy).join(project) : text;
    const lines = stack.split("\n");
    const own = lines.map((line) => /^\s*at /u.test(line) && OWN_FRAME.test(line));
    const limit = Error.stackTraceLimit;
    let frames = 0;
    return lines
        .filter((line, index) => !own[index] && !(CARRIER_FRAME.test(line) && (own[index - 1] || own[index + 1])))
        .map((line) => {
        const frame = FRAME_PATH.exec(placed(line));
        if (!frame || !project || !isAbsolute(frame[2]) || !frame[2].startsWith(project + sep) || !loadedAsModule(frame[2]))
            return placed(line);
        return `${frame[1]}${pathToFileURL(frame[2]).href}${frame[3]}`;
    })
        .filter((line) => !/^\s*at /u.test(line) || typeof limit !== "number" || !Number.isFinite(limit) || ++frames <= limit)
        .join("\n");
}

module.exports = {
    callerLocation,
    framesAbove,
    placeOf,
    readScopedServerEvidence,
    registrationLocation,
    runnerExecutionScope,
    runnerTestId,
    stackAsWritten,
    writeNodeTestProcessTime,
    writeRunnerEvidence,
};
