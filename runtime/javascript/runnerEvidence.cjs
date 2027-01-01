"use strict";
const { findSourceMap } = require("node:module");
const { basename, dirname, isAbsolute, join, resolve, sep } = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const { appendEvidenceRecord, atomicWriteFileSync, sha256Hex, writeFileWhole } = require("./atomic.cjs");
const { SHARES_FILES, SYNCS_EACH_TEST, appendJsonLineSync, callSites, files, heldFile, isMeasured, localFile, maps, measuredFiles, part, pathOf, processInstanceToken, writeNodeTestProcessTime } = require("./processStart.cjs");
const { inferTestProvenance, testTags } = require("./provenance.cjs");
const { closeSync, fsyncSync, openSync, readFileSync } = files;
const [major, minor] = process.versions.node.split(".").map(Number);

// What a test's record says of its file, the same for each of its tests.
let lastRecorded = {};
// The same for a process's life, and a read of its environment is a call into
// Node, which each test's record would make.
const TEST_KIND = process.env["SUPERCOV_TEST_KIND"];
function recordedFile(runner, file) {
    if (lastRecorded.runner !== runner || lastRecorded.file !== file)
        lastRecorded = {
            runner,
            file,
            provenance: inferTestProvenance({ runner, file, explicitKind: TEST_KIND }),
            // A node:test worker owns a test file. Journals are read in path
            // order, and the first vectors read decide which witnesses a query
            // shows. Order files independently of the workers' names, keeping
            // the writer token and the observations in each file intact.
            journal: runner === "node:test" && file
                ? `node_test-${inFileName(file)}`
                : runner.replace(/[^A-Za-z0-9_-]/g, "_"),
        };
    return lastRecorded;
}
const IN_FILE_NAMES = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_.-";
function inFileName(file) {
    let name = "";
    for (let at = 0; at < file.length; at += 1)
        name += IN_FILE_NAMES.includes(file[at]) ? file[at] : `%${file.charCodeAt(at).toString(16)}`;
    return name.length <= 120 ? name : `${name.slice(0, 120)}-${shortHash(file)}`;
}
// FNV-1a: a few digits that are the same for a text in every run.
function shortHash(text) {
    let hash = 0x811c9dc5;
    for (let at = 0; at < text.length; at += 1)
        hash = Math.imul(hash ^ text.charCodeAt(at), 0x01000193);
    return (hash >>> 0).toString(36).padStart(7, "0");
}
// What names a test or a setup, whose id is a hash of it.
function idOf({ runner, file, line, column, name, role, parent, ordinal }) {
    const parts = [runner, file ?? "unknown", line ?? 0, column ?? 0, name];
    // Preserve existing top-level, uniquely registered test IDs. Nested tests
    // and repeated registrations need more than a shared source/name identity.
    if (role === "setup")
        parts.push("role", "setup");
    if (parent)
        parts.push("parent", parent);
    if (ordinal)
        parts.push("registration", ordinal);
    // Titles can themselves contain separator text. Domain-separate and encode
    // the extended identity structurally so it cannot alias a literal title.
    const key = parts.length > 5 ? JSON.stringify(["registration-v2", ...parts]) : parts.join("\0");
    return `${runner}:${sha256Hex(key).slice(0, 24)}`;
}
/**
 * What names a test beside what every record says of it: its place, the test
 * it is a subtest of, and which of the registrations alike in all that it is.
 *
 * A record has this in place of the test's id, and its reader works that out
 * (registration.rs, `recordedTestId`): it is a SHA-256, and in a process that
 * runs ten tests V8 has not compiled one by the last of them.
 */
function registrationOf({ line, column, parent, registrationOrdinal }) {
    return {
        line,
        column,
        ...(parent ? { parent: parent.testId } : {}),
        ...(registrationOrdinal ? { ordinal: registrationOrdinal } : {}),
    };
}
/** The id of the test a record is of. */
function recordedTestId({ testId, registration, provenance, testFile: file, test: name, role }) {
    return testId ?? idOf({ runner: provenance.runner, file, name, role, ...registration });
}
function runnerTestId(identity) {
    const { runner, file, name, role } = identity;
    return idOf({ runner, file: localFile(file), name, role, ...registrationOf(identity) });
}
// What this process registered, by a key of its own for each: what names it,
// and how many were.
const registered = new Map();
/** What is known of `identity`, whichever of the registrations alike it is. */
function registeredAs(identity) {
    const { runner, role, parent, line, column, name } = identity;
    const text = [runner, role, parent?.testKey, localFile(identity.file), line, column, name].join("\0");
    let key = shortHash(text);
    let known;
    while ((known = registered.get(key)) !== undefined && known.text !== text)
        key += "0";
    if (known === undefined)
        registered.set(key, known = { key, text, count: 0 });
    return known;
}
/**
 * An attempt at a test or a setup, as all that is told of it knows it. The
 * test's id is worked out for what asks for it: a process or a server told of
 * the attempt, a strong pass, a subtest.
 */
const RUN_ID = process.env["SUPERCOV_RUN_ID"] ?? "unscoped";
const WORKER_ID = process.env["JEST_WORKER_ID"] ?? process.pid;
class RunnerScope {
    #identity;
    #testId;
    constructor(identity, { key }) {
        const retry = identity.retry ?? 0;
        // Same hazard as the Playwright shim: a pooled runner's fresh workers
        // can share a pid, so the worker identity carries a per-process token.
        const token = processInstanceToken();
        this.#identity = identity;
        this.version = 1;
        this.runId = RUN_ID;
        this.workerId = `${identity.runner}-${WORKER_ID}-${token}`;
        // The files named by it are read in its order, which is the same in
        // every run.
        this.testKey = identity.registrationOrdinal ? `${key}-${identity.registrationOrdinal}` : key;
        this.retry = retry;
        // Different processes/worker threads can execute the same registration.
        // Their files must not collide even though the stable test ID is shared.
        this.attemptId = `${this.testKey}-${retry}-${token}`;
    }
    get testId() {
        return this.#testId ??= runnerTestId(this.#identity);
    }
    toJSON() {
        return { ...this, testId: this.testId };
    }
}
/** `known` is what `registeredAs` gives, where it has been asked. */
function runnerExecutionScope(identity, known = registeredAs(identity)) {
    return new RunnerScope(identity, known);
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
const ADDED = ["__", "/*", ")", "]", "}"];
function asAuthored(file, site) {
    const at = site.getPosition();
    const start = at - site.getColumnNumber() + 1;
    if (isMeasured(file) || (start > 0 && file.code[start - 1] !== "\n"))
        return false;
    const before = file.code.slice(start, at);
    return !ADDED.some((added) => before.includes(added));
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
    return !(path.includes("node_modules") && /[\\/]node_modules[\\/]/.test(path)) && !path.startsWith(OWN_DIRECTORY);
}
// The project's file a frame is in: undefined for one of a package's, of
// Supercov's or in no file.
function projectFileOf(site) {
    const name = site.getFileName();
    // One measured file can be made of several.
    const held = heldFile(name);
    const file = held !== undefined && isMeasured(held) ? placeOf(site).file : pathOf(name);
    return file !== undefined && projectFile(file) ? file : undefined;
}
const isLoader = (site) => String(site.getFileName()).startsWith("node:internal/modules/");
// A measured library can call back into a helper after the file that
// started it left the stack. The outer frame then points into the checkout
// through the library's source map. The worker knows which test file ran,
// but there is no registration line in that file to report.
function callbackWorker(place) {
    if (typeof Bun !== "undefined" || process.env.NODE_TEST_CONTEXT !== "child-v8")
        return undefined;
    const worker = process.argv[1];
    const copy = process.env.SUPERCOV_PROJECT_ROOT;
    const root = process.env.SUPERCOV_SOURCE_PROJECT_ROOT;
    const outer = pathOf(place.file);
    if (!worker || !copy || !root || !worker.startsWith(copy + sep) ||
        !outer?.startsWith(root + sep) || outer.startsWith(copy + sep) ||
        !measuredFiles().has(outer.slice(root.length + 1).split(sep).join("/")))
        return undefined;
    return worker;
}
// The place in the test file, by the frames of a call that registers a test,
// and whether they led through one file of the project's alone.
function registeredIn(sites) {
    let found;
    let file;
    let files = 0;
    let loaded = false;
    for (const site of sites) {
        if (isLoader(site)) {
            loaded = true;
            break;
        }
        const from = projectFileOf(site);
        if (from !== undefined && from !== file) {
            found = site;
            file = from;
            files += 1;
        }
    }
    const place = found && placeOf(found);
    const worker = files > 1 && !loaded && callbackWorker(place);
    if (worker) {
        const entry = sites.find(site => pathOf(site.getFileName()) === worker);
        return { place: entry ? placeOf(entry) : { file: worker } };
    }
    return { place, only: files === 1 ? file : undefined };
}
// Whether these two frames, or one where a call has no more, tell all there
// is: the second is Node loading the first's file, or the node:test adapter
// calling a suite or a test of the first's file, which `within` says no other
// file of the project's led to.
function tellsAll([caller, next], within) {
    if (caller === undefined)
        return false;
    if (next === undefined || isLoader(next))
        return true;
    return within !== undefined && next.getFunctionName() === "callBody" &&
        String(next.getFileName()).startsWith(OWN_DIRECTORY) && projectFileOf(caller) === within;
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
 *
 * `only` is the project's file that led to it, where no other did: `within`
 * for what is registered in it. Two frames tell that of most tests, and a
 * stack of a hundred is most of what asking costs.
 */
function registrationLocation(boundary = registrationLocation, within = undefined) {
    const limit = Error.stackTraceLimit;
    const near = limit > 0 ? framesAbove(boundary, 2) ?? [] : [];
    const sites = tellsAll(near, within) ? near.slice(0, 1) : framesAbove(boundary, limit > 0 && limit < 100 ? 100 : limit);
    if (sites !== undefined) {
        const caller = (sites.length > 0 && toldPlace(sites[0])) || {};
        const { place, only } = registeredIn(sites);
        return { caller, test: place ?? runningTest(caller), only };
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
    let several = false;
    for (const line of lines) {
        const entry = line.trim();
        if (LOADER_FRAME.test(entry)) {
            several = false;
            break;
        }
        const location = frameLocation(entry);
        if (location && projectFile(location.file) && location.file !== test?.file) {
            several = test !== undefined;
            test = location;
        }
    }
    const worker = several && callbackWorker(test);
    if (worker)
        test = lines.map(line => frameLocation(line.trim())).find(frame => pathOf(frame?.file) === worker) ?? { file: worker };
    return { caller: toldByNode(boundary) ?? caller, test: test ?? runningTest(caller) };
}
// SUPERCOV_DURABLE_EVIDENCE_EACH_TEST=1 asks for all a finished test recorded
// to be on disk: what a server it asked or a process it started wrote for it
// is in the attempt's own journal.
function syncAttemptJournal(scope) {
    let descriptor;
    try {
        descriptor = openSync(require("./transport.cjs").serverEvidencePath(scope), "r+");
    }
    catch {
        return;
    }
    try {
        fsyncSync(descriptor);
    }
    finally {
        closeSync(descriptor);
    }
}
// `server` is the log of what the test reached in this process
// (flushBufferedServerEvidence). What its journal has, the report joins. Where
// a process runs one test at a time, `runtime` is what ran since the one before
// (runtimeSnapshot). A test that was never begun has no scope.
function writeRunnerEvidence(identity, status, scope, evidenceDirectoryOverride, phases = [], server = [], snapshot = false, durationMs = undefined, runtime = []) {
    const given = evidenceDirectoryOverride ?? process.env["SUPERCOV_EVIDENCE_DIR"];
    if (!given)
        return;
    const evidenceDirectory = isAbsolute(given) ? given : resolve(given);
    const testFile = localFile(identity.file);
    const recorded = recordedFile(identity.runner, testFile);
    const tags = identity.role || (identity.tags === undefined && !identity.name.includes("@")) ? [] : testTags(identity.tags, [identity.name]);
    const payload = {
        ...(identity.testId ? { testId: identity.testId } : { registration: registrationOf(identity) }),
        ...(scope ? { scope: { ...scope } } : {}),
        test: identity.name,
        ...(testFile ? { testFile } : {}),
        title: identity.name.split(" > ").at(-1) ?? identity.name,
        retry: identity.retry ?? 0,
        status,
        ...(typeof durationMs === "number" ? { durationMs: Math.round(durationMs) } : {}),
        ...(identity.role ? { role: identity.role } : {}),
        provenance: tags.length === 0
            ? recorded.provenance
            : inferTestProvenance({ runner: identity.runner, file: testFile, explicitKind: TEST_KIND, tags }),
        ...(phases.length > 0 ? { phases } : {}),
        runtime,
        browser: [],
        server,
    };
    if (SYNCS_EACH_TEST && scope)
        syncAttemptJournal(scope);
    if (snapshot) {
        // A timeout can stop a Bun callback before its final write. Commit
        // every snapshot as a complete line, even the first unknown result.
        const attempt = `attempt-${scope.attemptId}`;
        const text = JSON.stringify(payload);
        if (SYNCS_EACH_TEST || !SHARES_FILES) {
            const publish = SYNCS_EACH_TEST ? atomicWriteFileSync : writeFileWhole;
            publish(resolve(evidenceDirectory, attempt, "mcdc.json"), text);
        } else {
            const path = resolve(evidenceDirectory, `${attempt}.bun.jsonl`);
            // A long list of assertions would write a quadratic amount
            // of data to one file. Keep only the latest snapshot then.
            if (phases.length >= 8 || text.length >= 8192)
                writeFileWhole(path, text + "\n");
            else
                appendJsonLineSync(path, text);
        }
    } else {
        appendEvidenceRecord(evidenceDirectory, recorded.journal, payload);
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
//   `at seal (/home/me/shop/src/crypto.js:3:11)` for `file:///home/...`.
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
// A text with each path in the copy as it is in the checkout. What is around
// a package, the rest of its repository, is around its copy too.
function inTheCheckout(text) {
    let copy = process.env["SUPERCOV_PROJECT_ROOT"];
    let project = process.env["SUPERCOV_SOURCE_PROJECT_ROOT"];
    if (!copy || !project || copy === project)
        return text;
    // In a container the copy is where that has it.
    if (basename(copy) !== basename(project))
        return text.split(copy).join(project);
    while (basename(copy) && basename(copy) === basename(project)) {
        copy = dirname(copy);
        project = dirname(project);
    }
    return text.split(join(copy, sep)).join(join(project, sep));
}
// `whereItRan` leaves each file where the stack has it: for a printer that
// takes its working directory off a frame itself, and would not know the
// project's.
function stackAsWritten(stack, whereItRan = false) {
    const project = whereItRan ? undefined : process.env["SUPERCOV_SOURCE_PROJECT_ROOT"];
    const placed = (text) => whereItRan ? text : inTheCheckout(text);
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

// A test using Undici directly bypasses global fetch. On a shared local
// server those requests could be credited to whichever test made an
// assertion in the same millisecond. Match the two ends of the connection
// in this process without putting test details on the wire.
function followLocalRequests(currentRequestContext) {
    const channels = require("node:diagnostics_channel");
    if (!channels?.subscribe)
        return;
    const clients = new WeakMap();
    const waiting = new Map();
    const received = new WeakMap();
    const loopback = (ip) => ip === "::1" ? 6 : ip === "127.0.0.1" || ip === "::ffff:127.0.0.1" ? 4 : 0;
    const connection = (from, port, to, dest) => {
        const source = loopback(from), target = loopback(to);
        return source && target && port && dest && `${source}:${port}-${target}:${dest}`;
    };
    // A pool may send the next test's request in the previous test's
    // context. Take ownership at creation and queue in HTTP/1 wire order.
    channels.subscribe("undici:request:create", (message) => {
        const request = message?.request;
        if (request && typeof request === "object")
            clients.set(request, { context: currentRequestContext(), method: request.method, path: request.path });
    });
    const remove = (client) => {
        if (!client?.key)
            return;
        const queue = waiting.get(client.key);
        queue.delete(client);
        if (!queue.size)
            waiting.delete(client.key);
        client.key = void 0;
        client.socket = void 0;
    };
    channels.subscribe("undici:client:sendHeaders", (message) => {
        const socket = message?.socket;
        const client = clients.get(message?.request);
        if (!client || !socket || message.request.upgrade || client.method === "CONNECT")
            return;
        remove(client);
        const key = connection(socket.localAddress, socket.localPort, socket.remoteAddress, socket.remotePort);
        if (!key)
            return;
        client.key = key;
        client.socket = socket;
        if (!waiting.has(key))
            waiting.set(key, new Set());
        waiting.get(key).add(client);
    });
    // Another local process may have answered, or the request may fail.
    const forget = (message) => remove(clients.get(message?.request));
    channels.subscribe("undici:request:headers", forget);
    channels.subscribe("undici:request:error", forget);
    const accept = (request) => {
        if (!waiting.size || !request.socket)
            return;
        const peer = request.socket;
        const queue = waiting.get(connection(peer.remoteAddress, peer.remotePort, peer.localAddress, peer.localPort));
        if (!queue)
            return;
        const client = queue.values().next().value;
        const { scope, phaseId } = client.context;
        if (scope && !client.socket.destroyed && client.method === request.method && client.path === request.url)
            received.set(request, { scope, phaseId });
        remove(client);
    };
    return { received, accept };
}

module.exports = {
    __proto__: null,
    followLocalRequests,
    framesAbove,
    inTheCheckout,
    placeOf,
    recordedTestId,
    registeredAs,
    registrationLocation,
    registrationOf,
    runnerExecutionScope,
    runnerTestId,
    stackAsWritten,
    writeNodeTestProcessTime,
    writeRunnerEvidence,
};
